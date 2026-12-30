//! Writes form fields, buttons and links into the bytes of a PDF.

use std::collections::{HashMap, HashSet};

use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId, Stream, decode_text_string, dictionary, text_string};
use oxie_core::{Control, ControlAction, ControlKind, EngineError, PageFrame, PageIndex};

use crate::security::WIN_ANSI_HIGH;

const READ_ONLY: i64 = 1;
const REQUIRED: i64 = 1 << 1;
const MULTILINE: i64 = 1 << 12;
const PUSH_BUTTON: i64 = 1 << 16;
const COMBO: i64 = 1 << 17;
const COMB: i64 = 1 << 24;
const MAX_DEPTH: usize = 32;
const LINE_GRAY: f32 = 0.6;

type Result<T> = std::result::Result<T, EngineError>;

fn failed(what: impl std::fmt::Display) -> EngineError {
    EngineError::Edit(what.to_string())
}

fn broken(e: lopdf::Error) -> EngineError {
    failed(format!("The page could not be changed: {e}"))
}

/// What only the document session knows about its pages.
pub struct Pages<'a> {
    /// By page: the one that is changed, and those that something leads to.
    pub frames: &'a HashMap<PageIndex, PageFrame>,
    /// Of letters in Helvetica Bold, by their WinAnsi code.
    pub bold: &'a [f64],
}

/// What a field held. It has to be entered again when its look changed.
#[derive(Debug, PartialEq)]
pub enum Held {
    Text(String),
    Option(usize),
}

fn load(bytes: &[u8], password: Option<&str>) -> Result<Document> {
    let read = match password {
        Some(password) => Document::load_mem_with_options(bytes, LoadOptions::with_password(password)),
        None => Document::load_mem(bytes),
    };
    let doc = read.map_err(|e| failed(format!("The PDF could not be read: {e}")))?;
    if doc.is_encrypted() { Err(failed("The PDF is protected.")) } else { Ok(doc) }
}

/// Change the document and write it out again. One with a password keeps it.
fn rewrite<T>(
    bytes: &[u8],
    password: Option<&str>,
    change: impl FnOnce(&mut Document) -> Result<T>,
) -> Result<(Vec<u8>, T)> {
    let mut doc = load(bytes, password)?;
    let lock = doc.encryption_state.take();
    let result = change(&mut doc)?;
    doc.prune_objects();
    if let Some(state) = lock {
        doc.encrypt(&state).map_err(broken)?;
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok((out, result))
}

pub fn put(
    bytes: &[u8],
    password: Option<&str>,
    page: PageIndex,
    controls: &[Control],
    framed: bool,
    pages: &Pages,
) -> Result<Vec<u8>> {
    let done = rewrite(bytes, password, |doc| {
        let page_id = page_id(doc, page)?;
        let mut names = field_names(doc, None);
        let mut widgets = Vec::new();
        let mut annots = annotations(doc, page_id)?;
        for control in controls {
            let id = add(doc, page_id, control, page, framed, pages, &mut names)?;
            annots.push(Object::Reference(id));
            if control.kind.is_field() {
                widgets.push(Object::Reference(id));
            }
        }
        doc.get_dictionary_mut(page_id).map_err(broken)?.set("Annots", annots);
        if !widgets.is_empty() {
            add_to_form(doc, widgets)?;
        }
        Ok(())
    })?;
    Ok(done.0)
}

pub fn change(
    bytes: &[u8],
    password: Option<&str>,
    (page, annot_index): (PageIndex, u32),
    (before, after): (&Control, &Control),
    pages: &Pages,
) -> Result<(Vec<u8>, Option<Held>)> {
    rewrite(bytes, password, |doc| {
        let page_id = page_id(doc, page)?;
        let id = annotation(doc, page_id, annot_index)?;
        let frame = frame_of(pages, page)?;
        let field = field_of(doc, id);
        let resized = (before.rect.width, before.rect.height) != (after.rect.width, after.rect.height);

        if after.kind.is_field() && before.name != after.name {
            let names = field_names(doc, Some(field));
            let name = free_name(&names, &after.name, &after.kind);
            doc.get_dictionary_mut(field).map_err(broken)?.set("T", text_string(&name));
        }
        if before.required != after.required {
            set_flags(doc, field, REQUIRED, after.required)?;
        }
        if before.rect != after.rect {
            let widget = doc.get_dictionary_mut(id).map_err(broken)?;
            widget.set("Rect", numbers(&frame.rect_to_pdf(after.rect)));
            widget.remove(b"QuadPoints");
        }

        let mut redraw = resized;
        match (&before.kind, &after.kind) {
            (ControlKind::Text { multiline: was, .. }, ControlKind::Text { multiline, .. }) if was != multiline => {
                set_flags(doc, field, MULTILINE, *multiline)?;
                redraw = true;
            }
            (ControlKind::Choice { options: was }, ControlKind::Choice { options }) if was != options => {
                let dict = doc.get_dictionary_mut(field).map_err(broken)?;
                dict.set("Opt", option_list(options));
                dict.remove(b"I");
                let chosen = dict.get(b"V").ok().and_then(|v| decode_text_string(v).ok());
                if chosen.is_some_and(|c| !options.contains(&c)) {
                    dict.remove(b"V");
                }
                redraw = true;
            }
            (ControlKind::Button { title: old, color: was, .. }, ControlKind::Button { title, color, .. })
                if old != title || was != color =>
            {
                redraw = true;
            }
            _ => {}
        }
        if let (Some(was), Some(action)) = (before.kind.action(), after.kind.action())
            && was != action
        {
            let written = action_dict(doc, action, pages)?;
            let dict = doc.get_dictionary_mut(id).map_err(broken)?;
            dict.remove(b"Dest");
            dict.remove(b"A");
            if let Some(written) = written {
                dict.set("A", written);
            }
        }
        // What is in a field that is only for reading cannot be entered again.
        if !redraw || (after.kind.is_field() && flags(doc, field) & READ_ONLY != 0) {
            return Ok(None);
        }

        let size = (after.rect.width, after.rect.height);
        match &after.kind {
            ControlKind::Text { multiline, .. } => {
                fit_letters(doc, field, font_size(size.1, *multiline));
                draw_blank(doc, id, size, frame.quarter_turns)?;
                Ok(take_value(doc, field).map(Held::Text))
            }
            ControlKind::Choice { options } => {
                fit_letters(doc, field, font_size(size.1, false));
                draw_blank(doc, id, size, frame.quarter_turns)?;
                let chosen = take_value(doc, field);
                Ok(chosen.and_then(|v| options.iter().position(|o| *o == v)).map(Held::Option))
            }
            ControlKind::Button { title, color, .. } => {
                draw_button(doc, id, title, *color, size, frame.quarter_turns, pages.bold)?;
                Ok(None)
            }
            // Its two pictures are stretched by whoever shows it.
            ControlKind::CheckBox | ControlKind::Link { .. } | ControlKind::Other => Ok(None),
        }
    })
}

pub fn remove(bytes: &[u8], password: Option<&str>, page: PageIndex, annot_index: u32) -> Result<Vec<u8>> {
    let done = rewrite(bytes, password, |doc| {
        let page_id = page_id(doc, page)?;
        let id = annotation(doc, page_id, annot_index)?;
        let mut annots = annotations(doc, page_id)?;
        annots.remove(annot_index as usize);
        doc.get_dictionary_mut(page_id).map_err(broken)?.set("Annots", annots);
        // Out of its field, and that out of the form when nothing of it is left.
        let mut gone = id;
        for _ in 0..MAX_DEPTH {
            let parent = doc.get_dictionary(gone).ok().and_then(|d| d.get(b"Parent").ok()?.as_reference().ok());
            let Some(parent) = parent else {
                let mut form = form_dict(doc);
                let fields = list(doc, &form, b"Fields");
                let kept: Vec<_> = fields.into_iter().filter(|f| f.as_reference().ok() != Some(gone)).collect();
                form.set("Fields", kept);
                doc.catalog_mut().map_err(broken)?.set("AcroForm", form);
                break;
            };
            let kids = doc.get_dictionary(parent).map(|d| list(doc, d, b"Kids")).unwrap_or_default();
            let kept: Vec<_> = kids.into_iter().filter(|k| k.as_reference().ok() != Some(gone)).collect();
            let is_empty = kept.is_empty();
            if let Ok(dict) = doc.get_dictionary_mut(parent) {
                dict.set("Kids", kept);
            }
            if !is_empty {
                break;
            }
            gone = parent;
        }
        Ok(())
    })?;
    Ok(done.0)
}

/// What fields say to begin with, to be entered again.
pub type FirstTexts = Vec<(PageIndex, u32, String)>;

/// Empty every field, or put back what it says to begin with.
pub fn clear(bytes: &[u8], password: Option<&str>) -> Result<(Vec<u8>, FirstTexts)> {
    rewrite(bytes, password, |doc| {
        let mut widgets = Vec::new();
        for (number, page) in doc.get_pages() {
            for (i, annot) in annotations(doc, page)?.iter().enumerate() {
                let Ok(id) = annot.as_reference() else { continue };
                let is_widget = doc.get_dictionary(id).is_ok_and(|d| d.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Widget"));
                if is_widget {
                    widgets.push((PageIndex::new(number - 1), i as u32, id));
                }
            }
        }
        let mut texts = Vec::new();
        for (page, index, id) in widgets {
            let field = field_of(doc, id);
            let kind = inherited(doc, field, b"FT").and_then(|k| k.as_name().ok()).unwrap_or_default().to_vec();
            let first = inherited(doc, field, b"DV").cloned();
            match kind.as_slice() {
                b"Tx" | b"Ch" => {
                    let turns = doc
                        .get_dictionary(id)
                        .ok()
                        .and_then(|d| d.get_deref(b"MK", doc).ok()?.as_dict().ok()?.get(b"R").ok()?.as_i64().ok())
                        .unwrap_or(0);
                    let turns = (turns.rem_euclid(360) / 90) as u8;
                    let Some(size) = shown_size(doc, id, turns) else { continue };
                    if let Some(text) = first.as_ref().and_then(|v| decode_text_string(v).ok()).filter(|t| !t.is_empty())
                        && kind == b"Tx"
                    {
                        texts.push((page, index, text));
                    }
                    let dict = doc.get_dictionary_mut(field).map_err(broken)?;
                    dict.remove(b"V");
                    dict.remove(b"I");
                    draw_blank(doc, id, size, turns)?;
                }
                b"Btn" if flags(doc, field) & PUSH_BUTTON == 0 => {
                    doc.get_dictionary_mut(field).map_err(broken)?.set("V", Object::Name(b"Off".to_vec()));
                    doc.get_dictionary_mut(id).map_err(broken)?.set("AS", Object::Name(b"Off".to_vec()));
                }
                _ => {}
            }
        }
        Ok(texts)
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ButtonInfo {
    pub title: String,
    pub color: [u8; 3],
    pub action: ControlAction,
}

/// What the buttons in a document say and do, which PDFium does not tell.
pub fn buttons(bytes: &[u8], password: Option<&str>) -> Result<HashMap<(PageIndex, u32), ButtonInfo>> {
    let doc = load(bytes, password)?;
    let pages = doc.get_pages();
    let numbers: HashMap<ObjectId, u32> = pages.iter().map(|(n, id)| (*id, n - 1)).collect();
    let mut found = HashMap::new();
    for (&number, &page) in &pages {
        let Ok(dict) = doc.get_dictionary(page) else { continue };
        for (i, annot) in list(&doc, dict, b"Annots").iter().enumerate() {
            let Ok((id, Object::Dictionary(widget))) = doc.dereference(annot) else { continue };
            let field = id.map_or(0, |id| flags(&doc, field_of(&doc, id)));
            if field & PUSH_BUTTON == 0 {
                continue;
            }
            let look = widget.get_deref(b"MK", &doc).ok().and_then(|m| m.as_dict().ok());
            let title = look.and_then(|m| decode_text_string(m.get_deref(b"CA", &doc).ok()?).ok()).unwrap_or_default();
            let color = look.and_then(|m| rgb(m.get_deref(b"BG", &doc).ok()?)).unwrap_or([128; 3]);
            let action = widget.get_deref(b"A", &doc).ok().and_then(|a| read_action(&doc, a.as_dict().ok()?, &numbers));
            let info = ButtonInfo { title, color, action: action.unwrap_or(ControlAction::None) };
            found.insert((PageIndex::new(number - 1), i as u32), info);
        }
    }
    Ok(found)
}

fn read_action(doc: &Document, action: &Dictionary, pages: &HashMap<ObjectId, u32>) -> Option<ControlAction> {
    match action.get_deref(b"S", doc).ok()?.as_name().ok()? {
        b"URI" => {
            let uri = action.get_deref(b"URI", doc).ok()?.as_str().ok()?;
            Some(ControlAction::Web(String::from_utf8_lossy(uri).into_owned()))
        }
        b"GoTo" => {
            let to = action.get_deref(b"D", doc).ok()?.as_array().ok()?.first()?.as_reference().ok()?;
            Some(ControlAction::Page(PageIndex::new(*pages.get(&to)?)))
        }
        b"ResetForm" => Some(ControlAction::ClearForm),
        b"Named" if action.get_deref(b"N", doc).ok()?.as_name().ok()? == b"Print" => Some(ControlAction::Print),
        _ => None,
    }
}

fn rgb(color: &Object) -> Option<[u8; 3]> {
    let parts: Vec<f64> = color.as_array().ok()?.iter().map(|c| c.as_float_f64().ok()).collect::<Option<_>>()?;
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    match parts.as_slice() {
        [gray] => Some([byte(*gray); 3]),
        [r, g, b] => Some([byte(*r), byte(*g), byte(*b)]),
        [c, m, y, k] => Some([c, m, y].map(|v| byte((1.0 - v) * (1.0 - k)))),
        _ => None,
    }
}

fn page_id(doc: &Document, page: PageIndex) -> Result<ObjectId> {
    doc.get_pages().get(&(page.0 + 1)).copied().ok_or(EngineError::PageOutOfRange(page.0))
}

fn frame_of<'a>(pages: &Pages<'a>, page: PageIndex) -> Result<&'a PageFrame> {
    pages.frames.get(&page).ok_or(EngineError::PageOutOfRange(page.0))
}

fn list(doc: &Document, dict: &Dictionary, key: &[u8]) -> Vec<Object> {
    dict.get_deref(key, doc).ok().and_then(|a| a.as_array().ok()).cloned().unwrap_or_default()
}

/// The annotations of a page, in their order, each an object of its own.
fn annotations(doc: &mut Document, page: ObjectId) -> Result<Vec<Object>> {
    let mut annots = list(doc, doc.get_dictionary(page).map_err(broken)?, b"Annots");
    for annot in &mut annots {
        if matches!(annot, Object::Dictionary(_)) {
            *annot = Object::Reference(doc.add_object(annot.clone()));
        }
    }
    Ok(annots)
}

/// One annotation, for sure an object of its own that can be changed.
fn annotation(doc: &mut Document, page: ObjectId, index: u32) -> Result<ObjectId> {
    let annots = annotations(doc, page)?;
    let id = annots.get(index as usize).and_then(|a| a.as_reference().ok());
    doc.get_dictionary_mut(page).map_err(broken)?.set("Annots", annots);
    id.filter(|id| doc.get_dictionary(*id).is_ok()).ok_or_else(|| failed("It is no longer on this page."))
}

/// Where the name of a widget's field is: often the widget itself.
fn field_of(doc: &Document, widget: ObjectId) -> ObjectId {
    let mut id = widget;
    for _ in 0..MAX_DEPTH {
        let Ok(dict) = doc.get_dictionary(id) else { break };
        if dict.has(b"T") {
            return id;
        }
        let Some(parent) = dict.get(b"Parent").ok().and_then(|p| p.as_reference().ok()) else { break };
        id = parent;
    }
    widget
}

fn inherited<'a>(doc: &'a Document, field: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut dict = doc.get_dictionary(field).ok()?;
    for _ in 0..MAX_DEPTH {
        if let Ok(found) = dict.get_deref(key, doc) {
            return Some(found);
        }
        dict = dict.get_deref(b"Parent", doc).ok()?.as_dict().ok()?;
    }
    None
}

fn flags(doc: &Document, field: ObjectId) -> i64 {
    inherited(doc, field, b"Ff").and_then(|f| f.as_i64().ok()).unwrap_or(0)
}

fn set_flags(doc: &mut Document, field: ObjectId, which: i64, on: bool) -> Result<()> {
    let now = flags(doc, field);
    let flags = if on { now | which } else { now & !which };
    doc.get_dictionary_mut(field).map_err(broken)?.set("Ff", flags);
    Ok(())
}

/// Empty a field, as only a new value is drawn, and give what it held.
fn take_value(doc: &mut Document, field: ObjectId) -> Option<String> {
    let held = inherited(doc, field, b"V").and_then(|v| decode_text_string(v).ok()).filter(|v| !v.is_empty())?;
    let dict = doc.get_dictionary_mut(field).ok()?;
    dict.remove(b"V");
    dict.remove(b"I");
    Some(held)
}

fn form_dict(doc: &Document) -> Dictionary {
    let form = doc.catalog().ok().and_then(|c| c.get_deref(b"AcroForm", doc).ok()?.as_dict().ok());
    form.cloned().unwrap_or_default()
}

/// The names of all fields but `except`, in full.
fn field_names(doc: &Document, except: Option<ObjectId>) -> HashSet<String> {
    let mut names = HashSet::new();
    let fields = list(doc, &form_dict(doc), b"Fields");
    let mut open: Vec<(Object, String, usize)> = fields.into_iter().map(|f| (f, String::new(), 0)).collect();
    while let Some((field, above, depth)) = open.pop() {
        let Ok((id, Object::Dictionary(dict))) = doc.dereference(&field) else { continue };
        if depth > MAX_DEPTH || (id.is_some() && id == except) {
            continue;
        }
        let own = dict.get_deref(b"T", doc).ok().and_then(|t| decode_text_string(t).ok());
        let name = match (above.is_empty(), own) {
            (true, own) => own.unwrap_or_default(),
            (false, Some(own)) => format!("{above}.{own}"),
            (false, None) => above,
        };
        open.extend(list(doc, dict, b"Kids").into_iter().map(|k| (k, name.clone(), depth + 1)));
        names.insert(name);
    }
    names
}

/// `wanted`, or something like it when that is taken. Dots would divide a name.
fn free_name(names: &HashSet<String>, wanted: &str, kind: &ControlKind) -> String {
    let wanted = wanted.replace('.', " ");
    let wanted = wanted.trim();
    let (base, first) = if wanted.is_empty() { (kind.label(), 1) } else { (wanted, 2) };
    if first == 2 && !names.contains(base) {
        return base.to_string();
    }
    (first..).map(|n| format!("{base} {n}")).find(|n| !names.contains(n)).unwrap_or_default()
}

/// List new fields in the form of the document, which is made if there is none.
fn add_to_form(doc: &mut Document, widgets: Vec<Object>) -> Result<()> {
    let mut form = form_dict(doc);
    let mut fields = list(doc, &form, b"Fields");
    fields.extend(widgets);
    form.set("Fields", fields);
    // The other description of the form would hide what was added here.
    form.remove(b"XFA");
    if !form.has(b"DA") {
        form.set("DA", Object::string_literal("/Helv 0 Tf 0 g"));
    }
    let dict_in = |dict: &Dictionary, key: &[u8]| {
        dict.get_deref(key, doc).ok().and_then(|d| d.as_dict().ok()).cloned().unwrap_or_default()
    };
    let mut resources = dict_in(&form, b"DR");
    let mut fonts = dict_in(&resources, b"Font");
    for (key, name) in [("Helv", "Helvetica"), ("HeBo", "Helvetica-Bold")] {
        if !fonts.has(key.as_bytes()) {
            fonts.set(key, doc.add_object(standard_font(name)));
        }
    }
    resources.set("Font", fonts);
    form.set("DR", resources);
    doc.catalog_mut().map_err(broken)?.set("AcroForm", form);
    Ok(())
}

fn standard_font(name: &str) -> Dictionary {
    dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => name, "Encoding" => "WinAnsiEncoding" }
}

fn numbers(values: &[f32]) -> Object {
    let tidy = |v: &f32| Object::Real((f64::from(*v) * 1000.0).round() / 1000.0);
    Object::Array(values.iter().map(tidy).collect())
}

fn option_list(options: &[String]) -> Object {
    Object::Array(options.iter().map(|o| text_string(o)).collect())
}

fn font_size(height: f32, multiline: bool) -> f32 {
    if multiline { 11.0 } else { (height * 0.6).clamp(6.0, 12.0).round() }
}

fn letters_of(size: f32) -> Object {
    Object::string_literal(format!("/Helv {size} Tf 0 g"))
}

/// Keep the letters in proportion to the field, if it was made here.
fn fit_letters(doc: &mut Document, field: ObjectId, size: f32) {
    if let Ok(dict) = doc.get_dictionary_mut(field)
        && dict.get(b"DA").and_then(Object::as_str).is_ok_and(|d| d.starts_with(b"/Helv ") && d.ends_with(b" Tf 0 g"))
    {
        dict.set("DA", letters_of(size));
    }
}

fn add(
    doc: &mut Document,
    page_id: ObjectId,
    control: &Control,
    page: PageIndex,
    framed: bool,
    pages: &Pages,
    names: &mut HashSet<String>,
) -> Result<ObjectId> {
    let frame = frame_of(pages, page)?;
    let turns = frame.quarter_turns;
    let size = (control.rect.width, control.rect.height);
    let rect = numbers(&frame.rect_to_pdf(control.rect));
    if let ControlKind::Link { action } = &control.kind {
        let mut link = dictionary! {
            "Type" => "Annot", "Subtype" => "Link", "Rect" => rect, "P" => page_id, "F" => 4,
            "Border" => vec![0.into(), 0.into(), 0.into()],
        };
        if let Some(action) = action_dict(doc, action, pages)? {
            link.set("A", action);
        }
        return Ok(doc.add_object(link));
    }

    let name = free_name(names, &control.name, &control.kind);
    let mut widget = dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "Rect" => rect, "P" => page_id, "F" => 4,
        "T" => text_string(&name), "TU" => text_string(&name),
    };
    names.insert(name);
    let mut look = Dictionary::new();
    if turns != 0 {
        look.set("R", i64::from(turns % 4) * 90);
    }
    if framed && !matches!(control.kind, ControlKind::Button { .. }) {
        look.set("BC", numbers(&[LINE_GRAY]));
        widget.set("BS", dictionary! { "W" => 1, "S" => "S" });
    }
    widget.set("MK", look);
    let mut flags = if control.required { REQUIRED } else { 0 };
    match &control.kind {
        ControlKind::Text { multiline, comb } => {
            widget.set("FT", "Tx");
            widget.set("DA", letters_of(font_size(size.1, *multiline)));
            if let Some(letters) = comb {
                flags |= COMB;
                widget.set("MaxLen", i64::from(*letters));
            } else if *multiline {
                flags |= MULTILINE;
            }
        }
        ControlKind::Choice { options } => {
            widget.set("FT", "Ch");
            widget.set("DA", letters_of(font_size(size.1, false)));
            widget.set("Opt", option_list(options));
            flags |= COMBO;
        }
        ControlKind::CheckBox => {
            widget.set("FT", "Btn");
            widget.set("V", "Off");
            widget.set("AS", "Off");
        }
        ControlKind::Button { action, .. } => {
            widget.set("FT", "Btn");
            widget.set("H", "P");
            flags |= PUSH_BUTTON;
            if let Some(action) = action_dict(doc, action, pages)? {
                widget.set("A", action);
            }
        }
        ControlKind::Link { .. } | ControlKind::Other => return Err(failed("This cannot be added to a page.")),
    }
    widget.set("Ff", flags);
    let id = doc.add_object(widget);
    match &control.kind {
        ControlKind::Button { title, color, .. } => draw_button(doc, id, title, *color, size, turns, pages.bold)?,
        ControlKind::CheckBox => draw_check(doc, id, size, turns, framed)?,
        _ => draw_blank(doc, id, size, turns)?,
    }
    Ok(id)
}

fn action_dict(doc: &Document, action: &ControlAction, pages: &Pages) -> Result<Option<Dictionary>> {
    Ok(match action {
        ControlAction::None => None,
        ControlAction::Page(page) => {
            let (_, top) = frame_of(pages, *page)?.to_pdf(0.0, 0.0);
            let to = vec![page_id(doc, *page)?.into(), "XYZ".into(), Object::Null, top.into(), Object::Null];
            Some(dictionary! { "S" => "GoTo", "D" => to })
        }
        ControlAction::Web(address) => {
            // An address in a PDF is plain ASCII.
            let mut ascii = String::new();
            for byte in address.bytes() {
                if byte.is_ascii_graphic() {
                    ascii.push(char::from(byte));
                } else {
                    ascii.push_str(&format!("%{byte:02X}"));
                }
            }
            Some(dictionary! { "S" => "URI", "URI" => Object::string_literal(ascii) })
        }
        ControlAction::Print => Some(dictionary! { "S" => "Named", "N" => "Print" }),
        ControlAction::ClearForm => Some(dictionary! { "S" => "ResetForm" }),
    })
}

/// The size of a widget as it is seen on its page.
fn shown_size(doc: &Document, widget: ObjectId, turns: u8) -> Option<(f32, f32)> {
    let rect = doc.get_dictionary(widget).ok()?.get_deref(b"Rect", doc).ok()?.as_array().ok()?;
    let [l, b, r, t]: [f32; 4] =
        rect.iter().map(|v| v.as_float().ok()).collect::<Option<Vec<_>>>()?.try_into().ok()?;
    let (w, h) = ((r - l).abs(), (t - b).abs());
    Some(if turns.is_multiple_of(2) { (w, h) } else { (h, w) })
}

/// A picture for a widget, drawn upright from its lower left corner.
fn picture(doc: &mut Document, (w, h): (f32, f32), turns: u8, resources: Dictionary, content: String) -> ObjectId {
    let (a, b) = [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)][usize::from(turns % 4)];
    let dict = dictionary! {
        "Type" => "XObject", "Subtype" => "Form", "BBox" => numbers(&[0.0, 0.0, w, h]),
        "Matrix" => numbers(&[a, b, -b, a, 0.0, 0.0]), "Resources" => resources,
    };
    doc.add_object(Stream::new(dict, content.into_bytes()))
}

fn set_look(doc: &mut Document, widget: ObjectId, key: &str, value: Object) -> Result<()> {
    let look = doc.get_dictionary(widget).map_err(broken)?.get_deref(b"MK", doc);
    let mut look = look.ok().and_then(|m| m.as_dict().ok()).cloned().unwrap_or_default();
    look.set(key, value);
    doc.get_dictionary_mut(widget).map_err(broken)?.set("MK", look);
    Ok(())
}

/// The box of an empty field, in its own colors.
fn draw_blank(doc: &mut Document, widget: ObjectId, (w, h): (f32, f32), turns: u8) -> Result<()> {
    let look = doc.get_dictionary(widget).map_err(broken)?.get_deref(b"MK", doc).ok().and_then(|m| m.as_dict().ok());
    let color = |key: &[u8]| {
        let [r, g, b] = rgb(look?.get_deref(key, doc).ok()?)?.map(|v| f32::from(v) / 255.0);
        Some(format!("{r:.3} {g:.3} {b:.3}"))
    };
    let mut content = String::new();
    if let Some(back) = color(b"BG") {
        content += &format!("{back} rg 0 0 {w:.2} {h:.2} re f\n");
    }
    if let Some(line) = color(b"BC") {
        content += &format!("{line} RG 1 w 0.5 0.5 {:.2} {:.2} re S\n", w - 1.0, h - 1.0);
    }
    content += "/Tx BMC\nEMC\n";
    let normal = picture(doc, (w, h), turns, Dictionary::new(), content);
    doc.get_dictionary_mut(widget).map_err(broken)?.set("AP", dictionary! { "N" => normal });
    Ok(())
}

fn draw_check(doc: &mut Document, widget: ObjectId, (w, h): (f32, f32), turns: u8, framed: bool) -> Result<()> {
    let frame = if framed {
        format!("{LINE_GRAY} G 1 w 0.5 0.5 {:.2} {:.2} re S\n", w - 1.0, h - 1.0)
    } else {
        String::new()
    };
    let side = w.min(h);
    let at = |x: f32, y: f32| format!("{:.2} {:.2}", (w - side) * 0.5 + x * side, (h - side) * 0.5 + y * side);
    let mark = format!(
        "{frame}0 G {:.2} w 1 J 1 j {} m {} l {} l S\n",
        side * 0.11,
        at(0.24, 0.50),
        at(0.43, 0.29),
        at(0.77, 0.74)
    );
    let on = picture(doc, (w, h), turns, Dictionary::new(), mark);
    let off = picture(doc, (w, h), turns, Dictionary::new(), frame);
    let dict = doc.get_dictionary_mut(widget).map_err(broken)?;
    dict.set("AP", dictionary! { "N" => dictionary! { "Yes" => on, "Off" => off } });
    Ok(())
}

/// The letter in the encoding that every reader knows.
fn win_ansi(ch: char) -> Option<u8> {
    match ch {
        ' '..='~' | '\u{a0}'..='\u{ff}' => u8::try_from(u32::from(ch)).ok(),
        _ => WIN_ANSI_HIGH.chars().position(|c| c == ch).map(|i| 0x80 + i as u8),
    }
}

fn draw_button(
    doc: &mut Document,
    widget: ObjectId,
    title: &str,
    color: [u8; 3],
    (w, h): (f32, f32),
    turns: u8,
    bold: &[f64],
) -> Result<()> {
    let codes: Vec<u8> = title.chars().map(|c| win_ansi(c).unwrap_or(b'?')).collect();
    let wide: f64 = codes.iter().filter_map(|c| bold.get(usize::from(*c))).sum::<f64>() / 1000.0;
    let mut size = (h * 0.45).clamp(6.0, 18.0);
    if wide > 0.0 {
        size = size.min((w - 10.0).max(4.0) / wide as f32);
    }
    let [r, g, b] = color.map(|v| f32::from(v) / 255.0);
    let ink = if 0.299 * r + 0.587 * g + 0.114 * b > 0.65 { "0.1 g" } else { "1 g" };
    // A box with round corners.
    let q = (h * 0.25).min(w * 0.25).min(8.0);
    let k = q * 0.448;
    let hex: String = codes.iter().map(|c| format!("{c:02X}")).collect();
    let content = format!(
        "{r:.3} {g:.3} {b:.3} rg\n\
         {q:.2} 0 m {:.2} 0 l {:.2} 0 {w:.2} {k:.2} {w:.2} {q:.2} c {w:.2} {:.2} l\n\
         {w:.2} {:.2} {:.2} {h:.2} {:.2} {h:.2} c {q:.2} {h:.2} l\n\
         {k:.2} {h:.2} 0 {:.2} 0 {:.2} c 0 {q:.2} l 0 {k:.2} {k:.2} 0 {q:.2} 0 c f\n\
         BT {ink} /HeBo {size:.2} Tf {:.2} {:.2} Td <{hex}> Tj ET\n",
        w - q,
        w - k,
        h - q,
        h - k,
        w - k,
        w - q,
        h - k,
        h - q,
        (w - wide as f32 * size) * 0.5,
        // Capitals are 0.72 of the size high.
        (h - size * 0.72) * 0.5,
    );
    let font = doc.add_object(standard_font("Helvetica-Bold"));
    let resources = dictionary! { "Font" => dictionary! { "HeBo" => font } };
    let normal = picture(doc, (w, h), turns, resources, content);
    set_look(doc, widget, "CA", text_string(title))?;
    set_look(doc, widget, "BG", numbers(&[r, g, b]))?;
    let dict = doc.get_dictionary_mut(widget).map_err(broken)?;
    dict.set("DA", Object::string_literal(format!("/HeBo {size:.1} Tf {ink}")));
    dict.set("AP", dictionary! { "N" => normal });
    Ok(())
}
