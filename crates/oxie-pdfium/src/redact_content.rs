//! Removes individual letters from a page's own drawing instructions.
//!
//! PDFium can only delete whole text objects (often a full line or paragraph) and rewrites the
//! page while doing it, which can move everything else. Here only the letters inside a redaction
//! box are cut out, and the gap they leave is kept, so the rest of the page is untouched.
//! Text that is about to be replaced is taken out the same way.
//! A page that cannot be handled exactly is refused, and the caller flattens it instead.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use oxie_core::PageIndex;

/// `[left, bottom, right, top]` in PDF user space.
pub type Area = [f64; 4];
/// Widths, in thousandths of the font size, of a standard font's 256 codes.
pub type StandardWidths<'a> = dyn Fn(&str) -> Option<Vec<f64>> + 'a;

const MAX_CONTENT_BYTES: usize = 256 * 1024 * 1024;
const SPOKEN_TEXT_KEYS: [&[u8]; 3] = [b"ActualText", b"Alt", b"E"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Nothing in the area may survive, and a black box takes its place.
    Redact,
    /// Only the page's own letters go, to make room for new ones.
    Replace,
}

/// Cut `areas` out of `bytes`. Returns the new file and the pages that were refused, whose
/// drawing instructions are unchanged. `skip` lists pages already known to need flattening.
/// `None` when the whole file cannot be edited this way.
pub fn cut_text(
    bytes: &[u8],
    areas: &BTreeMap<PageIndex, Vec<Area>>,
    skip: &BTreeSet<PageIndex>,
    page_count: usize,
    standard_widths: &StandardWidths,
    purpose: Purpose,
) -> Option<(Vec<u8>, BTreeSet<PageIndex>)> {
    let mut doc = Document::load_mem(bytes).ok()?;
    if doc.is_encrypted() || doc.encryption_state.is_some() {
        return None;
    }
    let pages = doc.get_pages();
    if pages.len() != page_count {
        return None;
    }
    let mut refused = BTreeSet::new();
    for (&page, areas) in areas {
        let id = *pages.get(&(page.0 + 1))?;
        if purpose == Purpose::Redact {
            remove_annotations(&mut doc, id, areas);
        }
        if let Ok(dict) = doc.get_dictionary_mut(id) {
            dict.remove(b"Thumb");
            dict.remove(b"PieceInfo");
        }
        if skip.contains(&page) {
            continue;
        }
        match rewrite_page(&doc, id, areas, standard_widths, purpose) {
            Some(content) => {
                let mut stream = Stream::new(Dictionary::new(), content);
                let _ = stream.compress();
                let stream_id = doc.add_object(stream);
                doc.get_dictionary_mut(id).ok()?.set("Contents", stream_id);
            }
            None => {
                refused.insert(page);
            }
        }
    }
    if purpose == Purpose::Replace {
        return finish(doc, refused);
    }
    let touched: HashSet<ObjectId> = areas.keys().filter_map(|p| pages.get(&(p.0 + 1)).copied()).collect();
    remove_spoken_text(&mut doc, &touched);
    finish(doc, refused)
}

fn finish(mut doc: Document, refused: BTreeSet<PageIndex>) -> Option<(Vec<u8>, BTreeSet<PageIndex>)> {
    // The old instructions and removed notes must not stay behind in the file.
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out).ok()?;
    Some((out, refused))
}

/// Tagged PDFs keep a second copy of the words for screen readers.
fn remove_spoken_text(doc: &mut Document, pages: &HashSet<ObjectId>) {
    doc.traverse_objects(|object| {
        if let Object::Dictionary(d) = object
            && d.has(b"S")
            && d.has(b"P")
            && d.get(b"Pg").and_then(Object::as_reference).map_or(true, |pg| pages.contains(&pg))
        {
            for key in SPOKEN_TEXT_KEYS {
                d.remove(key);
            }
        }
    });
}

fn remove_annotations(doc: &mut Document, page: ObjectId, areas: &[Area]) {
    let Some(annots) = doc
        .get_dictionary(page)
        .ok()
        .and_then(|p| p.get_deref(b"Annots", doc).ok())
        .and_then(|a| a.as_array().ok())
        .cloned()
    else {
        return;
    };
    let mut kept = Vec::with_capacity(annots.len());
    let mut removed = Vec::new();
    for annot in annots {
        let hit = doc
            .dereference(&annot)
            .ok()
            .and_then(|(_, o)| o.as_dict().ok())
            .and_then(|d| numbers::<4>(d.get_deref(b"Rect", doc).ok()?))
            .is_some_and(|r| overlaps(bounds(&[(r[0], r[1]), (r[2], r[3])]), areas));
        if hit { removed.push(annot) } else { kept.push(annot) }
    }
    if removed.is_empty() {
        return;
    }
    if let Ok(dict) = doc.get_dictionary_mut(page) {
        dict.set("Annots", kept);
    }
    for annot in removed {
        let Ok(id) = annot.as_reference() else { continue };
        let Ok(dict) = doc.get_dictionary(id) else { continue };
        let popup = dict.get(b"Popup").and_then(Object::as_reference).ok();
        let is_field = dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Widget");
        let mut parent = dict.get(b"Parent").and_then(Object::as_reference).ok();
        if is_field {
            // What was typed into a field is stored on its parents and in the XFA copy too.
            for _ in 0..32 {
                let Some(field) = parent.and_then(|p| doc.get_dictionary_mut(p).ok()) else { break };
                for key in [&b"V"[..], b"DV", b"RV"] {
                    field.remove(key);
                }
                parent = field.get(b"Parent").and_then(Object::as_reference).ok();
            }
            remove_xfa(doc);
        }
        doc.delete_object(id);
        if let Some(popup) = popup {
            doc.delete_object(popup);
        }
    }
}

fn remove_xfa(doc: &mut Document) {
    let form = doc.catalog().ok().and_then(|c| c.get(b"AcroForm").ok()).and_then(|f| f.as_reference().ok());
    if let Some(id) = form {
        if let Ok(form) = doc.get_dictionary_mut(id) {
            form.remove(b"XFA");
        }
    } else if let Ok(catalog) = doc.catalog_mut()
        && let Ok(Object::Dictionary(form)) = catalog.get_mut(b"AcroForm")
    {
        form.remove(b"XFA");
    }
}

/// `[a b c d e f]`, as PDF writes it.
pub(crate) type Matrix = [f64; 6];
pub(crate) const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `a` applied first, then `b`.
pub(crate) fn concat(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn apply(m: Matrix, (x, y): (f64, f64)) -> (f64, f64) {
    (x * m[0] + y * m[2] + m[4], x * m[1] + y * m[3] + m[5])
}

fn bounds(points: &[(f64, f64)]) -> Area {
    points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| {
        [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
    })
}

fn box_bounds(m: Matrix, [l, b, r, t]: Area) -> Area {
    bounds(&[(l, b), (r, b), (l, t), (r, t)].map(|p| apply(m, p)))
}

fn overlaps(a: Area, areas: &[Area]) -> bool {
    areas.iter().any(|b| a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1])
}

pub(crate) fn numbers<const N: usize>(object: &Object) -> Option<[f64; N]> {
    number_list(object.as_array().ok()?)
}

fn number_list<const N: usize>(list: &[Object]) -> Option<[f64; N]> {
    let values: Vec<f64> = list.iter().map(|o| o.as_float_f64().ok()).collect::<Option<_>>()?;
    values.try_into().ok()
}

struct Font {
    /// Codes are two bytes long.
    wide: bool,
    /// Advance per code as a fraction of the font size.
    widths: HashMap<u16, f64>,
    other: f64,
}

impl Font {
    fn load(doc: &Document, dict: &Dictionary, standard_widths: &StandardWidths) -> Option<Self> {
        let subtype = dict.get_deref(b"Subtype", doc).ok()?.as_name().ok()?;
        if subtype == b"Type0" {
            // Any other encoding needs its character map to split the text into letters.
            if dict.get_deref(b"Encoding", doc).ok()?.as_name().ok()? != b"Identity-H" {
                return None;
            }
            let descendants = dict.get_deref(b"DescendantFonts", doc).ok()?.as_array().ok()?;
            let cid = doc.dereference(descendants.first()?).ok()?.1.as_dict().ok()?;
            let other = cid.get_deref(b"DW", doc).ok().and_then(|o| o.as_float_f64().ok()).unwrap_or(1000.0);
            let mut widths = HashMap::new();
            if let Ok(list) = cid.get_deref(b"W", doc) {
                read_cid_widths(doc, list.as_array().ok()?, &mut widths)?;
            }
            return Some(Self { wide: true, widths, other: other / 1000.0 });
        }
        let unit = if subtype == b"Type3" {
            numbers::<6>(dict.get_deref(b"FontMatrix", doc).ok()?)?[0]
        } else {
            0.001
        };
        let mut widths = HashMap::new();
        let mut other = 0.0;
        if let Ok(list) = dict.get_deref(b"Widths", doc) {
            let first = dict.get_deref(b"FirstChar", doc).ok()?.as_i64().ok()?;
            for (i, w) in list.as_array().ok()?.iter().enumerate() {
                let w = doc.dereference(w).ok()?.1.as_float_f64().ok()?;
                widths.insert(u16::try_from(first + i as i64).ok()?, w * unit);
            }
            other = dict
                .get_deref(b"FontDescriptor", doc)
                .and_then(|d| d.as_dict()?.get_deref(b"MissingWidth", doc)?.as_float_f64())
                .unwrap_or(0.0)
                * unit;
        } else {
            let name = dict.get_deref(b"BaseFont", doc).ok()?.as_name().ok()?;
            for (code, w) in standard_widths(std::str::from_utf8(name).ok()?)?.into_iter().enumerate() {
                widths.insert(code as u16, w * 0.001);
            }
        }
        Some(Self { wide: false, widths, other })
    }

    fn width(&self, code: u16) -> f64 {
        self.widths.get(&code).copied().unwrap_or(self.other)
    }
}

/// `W` mixes `first [w w w]` and `first last w`.
fn read_cid_widths(doc: &Document, list: &[Object], widths: &mut HashMap<u16, f64>) -> Option<()> {
    let at = |i: usize| list.get(i).and_then(|o| doc.dereference(o).ok()).map(|(_, o)| o);
    let mut i = 0;
    while i < list.len() {
        let first = u16::try_from(at(i)?.as_i64().ok()?).ok()?;
        if let Ok(run) = at(i + 1)?.as_array() {
            for (n, w) in run.iter().enumerate() {
                let w = doc.dereference(w).ok()?.1.as_float_f64().ok()?;
                widths.insert(u16::try_from(first as usize + n).ok()?, w / 1000.0);
            }
            i += 2;
        } else {
            let last = u16::try_from(at(i + 1)?.as_i64().ok()?).ok()?;
            let w = at(i + 2)?.as_float_f64().ok()?;
            widths.extend((first..=last).map(|c| (c, w / 1000.0)));
            i += 3;
        }
    }
    Some(())
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    font: Option<Rc<Font>>,
    size: f64,
    char_space: f64,
    word_space: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
}

struct Rewriter<'a> {
    areas: &'a [Area],
    s: State,
    text: Matrix,
    line: Matrix,
}

impl Rewriter<'_> {
    fn next_line(&mut self, x: f64, y: f64) {
        self.line = concat([1.0, 0.0, 0.0, 1.0, x, y], self.line);
        self.text = self.line;
    }

    fn advance(&mut self, x: f64) {
        self.text = concat([1.0, 0.0, 0.0, 1.0, x, 0.0], self.text);
    }

    fn is_covered(&self, width: f64) -> bool {
        let s = &self.s;
        let m = concat(concat([s.size * s.stretch, 0.0, 0.0, s.size, 0.0, s.rise], self.text), s.ctm);
        // The heart of the letter, so neighbours that only touch the box are kept.
        overlaps(box_bounds(m, [width * 0.25, 0.1, width * 0.75, 0.4]), self.areas)
    }

    /// Step over a run of text. Returns the run with covered letters cut out, if there are any.
    fn show(&mut self, items: &[Object]) -> Option<Option<Vec<Object>>> {
        let font = Rc::clone(self.s.font.as_ref()?);
        let (size, stretch) = (self.s.size, self.s.stretch);
        if size == 0.0 {
            return None;
        }
        let mut out = Vec::new();
        let mut run: Vec<u8> = Vec::new();
        let mut gap = 0.0;
        let mut cut = false;
        for item in items {
            let Object::String(bytes, _) = item else {
                let n = item.as_float_f64().ok()?;
                gap += n;
                self.advance(-n / 1000.0 * size * stretch);
                continue;
            };
            let step = if font.wide { 2 } else { 1 };
            if !bytes.len().is_multiple_of(step) {
                return None;
            }
            for code in bytes.chunks_exact(step) {
                let value = code.iter().fold(0u16, |v, b| v << 8 | u16::from(*b));
                let width = font.width(value);
                let space = if !font.wide && value == 32 { self.s.word_space } else { 0.0 };
                let step = width * size + self.s.char_space + space;
                if self.is_covered(width) {
                    cut = true;
                    gap -= step / size * 1000.0;
                } else {
                    if gap != 0.0 {
                        if !run.is_empty() {
                            out.push(Object::String(std::mem::take(&mut run), StringFormat::Hexadecimal));
                        }
                        out.push(Object::Real(std::mem::take(&mut gap)));
                    }
                    run.extend_from_slice(code);
                }
                self.advance(step * stretch);
            }
        }
        if !run.is_empty() {
            out.push(Object::String(run, StringFormat::Hexadecimal));
        }
        if gap != 0.0 {
            out.push(Object::Real(gap));
        }
        Some(cut.then_some(out))
    }
}

pub(crate) fn page_resources(doc: &Document, page: ObjectId) -> Option<&Dictionary> {
    let mut dict = doc.get_dictionary(page).ok()?;
    for _ in 0..64 {
        if let Ok(found) = dict.get_deref(b"Resources", doc) {
            return found.as_dict().ok();
        }
        dict = dict.get_deref(b"Parent", doc).ok()?.as_dict().ok()?;
    }
    None
}

/// The page's drawing instructions without the letters in `areas`, and with those areas painted
/// black. `None` when anything in them cannot be cut exactly.
fn rewrite_page(
    doc: &Document,
    page: ObjectId,
    areas: &[Area],
    standard_widths: &StandardWidths,
    purpose: Purpose,
) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    for id in doc.get_page_contents(page) {
        let stream = doc.get_object(id).ok()?.as_stream().ok()?;
        if stream.dict.has(b"Filter") {
            data.extend(stream.decompressed_content_with_limit(MAX_CONTENT_BYTES).ok()?);
        } else {
            data.extend_from_slice(&stream.content);
        }
        data.push(b'\n');
    }
    let start = data.iter().position(|b| !b.is_ascii_whitespace() && *b != 0).unwrap_or(data.len());
    let ops = Content::decode_strict(&data[start..]).ok()?.operations;

    let none = Dictionary::new();
    let resources = page_resources(doc, page).unwrap_or(&none);
    let resource = |kind: &[u8], name: &Object| -> Option<&Object> {
        let group = resources.get_deref(kind, doc).ok()?.as_dict().ok()?;
        group.get_deref(name.as_name().ok()?, doc).ok()
    };

    let mut fonts: HashMap<Vec<u8>, Option<Rc<Font>>> = HashMap::new();
    let mut stack: Vec<State> = Vec::new();
    let mut in_text = false;
    let mut r = Rewriter {
        areas,
        s: State {
            ctm: IDENTITY,
            font: None,
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
        },
        text: IDENTITY,
        line: IDENTITY,
    };
    let mut out = Vec::with_capacity(ops.len() + 8);
    out.push(Operation::new("q", vec![]));

    for mut op in ops {
        let number = |i: usize| op.operands.get(i).and_then(|o| o.as_float_f64().ok());
        match op.operator.as_str() {
            "q" => stack.push(r.s.clone()),
            "Q" => match stack.pop() {
                Some(state) => r.s = state,
                // A stray restore would undo the one wrapped around the page.
                None => continue,
            },
            "cm" => r.s.ctm = concat(number_list(&op.operands)?, r.s.ctm),
            "BT" => {
                in_text = true;
                (r.text, r.line) = (IDENTITY, IDENTITY);
            }
            "ET" => in_text = false,
            "Tc" => r.s.char_space = number(0)?,
            "Tw" => r.s.word_space = number(0)?,
            "Tz" => r.s.stretch = number(0)? / 100.0,
            "TL" => r.s.leading = number(0)?,
            "Ts" => r.s.rise = number(0)?,
            "Tf" => {
                r.s.size = number(1)?;
                let name = op.operands[0].as_name().ok()?.to_vec();
                r.s.font = fonts
                    .entry(name)
                    .or_insert_with(|| {
                        let dict = resource(b"Font", &op.operands[0])?.as_dict().ok()?;
                        Font::load(doc, dict, standard_widths).map(Rc::new)
                    })
                    .clone();
            }
            "Td" => r.next_line(number(0)?, number(1)?),
            "TD" => {
                r.s.leading = -number(1)?;
                r.next_line(number(0)?, number(1)?);
            }
            "Tm" => {
                r.line = number_list(&op.operands)?;
                r.text = r.line;
            }
            "T*" => r.next_line(0.0, -r.s.leading),
            "Tj" => {
                if let Some(cut) = r.show(&op.operands)? {
                    op = Operation::new("TJ", vec![Object::Array(cut)]);
                }
            }
            "TJ" => {
                if let Some(cut) = r.show(op.operands.first()?.as_array().ok()?)? {
                    op.operands = vec![Object::Array(cut)];
                }
            }
            "'" | "\"" => {
                if op.operator == "\"" {
                    (r.s.word_space, r.s.char_space) = (number(0)?, number(1)?);
                }
                r.next_line(0.0, -r.s.leading);
                if let Some(cut) = r.show(std::slice::from_ref(op.operands.last()?))? {
                    if op.operator == "\"" {
                        out.push(Operation::new("Tw", vec![op.operands[0].clone()]));
                        out.push(Operation::new("Tc", vec![op.operands[1].clone()]));
                    }
                    out.push(Operation::new("T*", vec![]));
                    op = Operation::new("TJ", vec![Object::Array(cut)]);
                }
            }
            "gs" => {
                let sets_font = resource(b"ExtGState", op.operands.first()?)
                    .and_then(|g| g.as_dict().ok())
                    .is_some_and(|g| g.has(b"Font"));
                if sets_font {
                    return None;
                }
            }
            "BI" if purpose == Purpose::Redact && overlaps(box_bounds(r.s.ctm, [0.0, 0.0, 1.0, 1.0]), areas) => return None,
            "Do" if purpose == Purpose::Redact => {
                if let Some(stream) = resource(b"XObject", op.operands.first()?).and_then(|o| o.as_stream().ok()) {
                    let is_form = stream.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Form");
                    let (m, area) = if is_form {
                        let m = stream.dict.get_deref(b"Matrix", doc).ok().and_then(numbers::<6>).unwrap_or(IDENTITY);
                        (concat(m, r.s.ctm), numbers::<4>(stream.dict.get_deref(b"BBox", doc).ok()?)?)
                    } else {
                        (r.s.ctm, [0.0, 0.0, 1.0, 1.0])
                    };
                    if overlaps(box_bounds(m, area), areas) {
                        return None;
                    }
                }
            }
            "BDC" | "DP" => {
                let props = match op.operands.get(1) {
                    Some(Object::Dictionary(d)) => Some(d),
                    Some(name) => resource(b"Properties", name).and_then(|p| p.as_dict().ok()),
                    None => None,
                };
                if let Some(props) = props.filter(|p| SPOKEN_TEXT_KEYS.iter().any(|k| p.has(k))) {
                    let mut props = props.clone();
                    for key in SPOKEN_TEXT_KEYS {
                        props.remove(key);
                    }
                    op.operands[1] = Object::Dictionary(props);
                }
            }
            _ => {}
        }
        out.push(op);
    }

    if in_text {
        out.push(Operation::new("ET", vec![]));
    }
    out.extend((0..=stack.len()).map(|_| Operation::new("Q", vec![])));
    if purpose == Purpose::Replace {
        return Content { operations: out }.encode().ok();
    }
    out.push(Operation::new("q", vec![]));
    out.push(Operation::new("g", vec![0.into()]));
    for &[left, bottom, right, top] in areas {
        let rect = [left, bottom, right - left, top - bottom].map(Object::Real);
        out.push(Operation::new("re", rect.to_vec()));
        out.push(Operation::new("f", vec![]));
    }
    out.push(Operation::new("Q", vec![]));
    Content { operations: out }.encode().ok()
}
