//! The signature's place in the PDF: the field, its look on the page, and the bytes it covers.

use std::collections::HashSet;

use lopdf::{Dictionary, Document, IncrementalDocument, Object, ObjectId, Stream, StringFormat, dictionary, text_string};
use oxie_core::{InkLayer, PageFrame, PageIndex, PageRect, PathSeg};

use crate::SignError;
use crate::certificate::utc_digits;

/// Room kept for the signature and its certificates.
const SIGNATURE_BYTES: usize = 16 * 1024;
/// Stands in for the byte offsets until they are known.
const UNKNOWN: i64 = 9_999_999_999;

/// What the signature looks like, in top-down page coordinates.
#[derive(Debug, Clone)]
pub struct Appearance {
    pub page: PageIndex,
    pub rect: PageRect,
    pub layers: Vec<InkLayer>,
}

#[derive(Debug, Clone, Default)]
pub struct SignRequest {
    pub name: String,
    pub reason: String,
    pub location: String,
    pub signed_at: i64,
    /// Allow no changes after this signature. Only the first one in a file can ask for that.
    pub lock: bool,
    /// `None` signs without showing anything on the page.
    pub appearance: Option<Appearance>,
}

fn pdf_error(e: impl std::fmt::Display) -> SignError {
    SignError::Pdf(format!("This PDF could not be signed ({e})."))
}

fn load(file: &[u8]) -> Result<Document, SignError> {
    let doc = Document::load_mem(file).map_err(|_| SignError::Damaged)?;
    if doc.is_encrypted() || doc.encryption_state.is_some() || doc.trailer.has(b"Encrypt") {
        return Err(SignError::Encrypted);
    }
    Ok(doc)
}

fn follow<'a>(doc: &'a Document, object: Option<&'a Object>) -> Option<&'a Object> {
    doc.dereference(object?).ok().map(|(_, o)| o)
}

fn sub<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    follow(doc, dict.get(key).ok())
}

fn text(doc: &Document, dict: &Dictionary, key: &[u8]) -> String {
    let Some(Object::String(bytes, _)) = sub(doc, dict, key) else {
        return String::new();
    };
    if let Some(utf16) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let units: Vec<u16> = utf16.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        bytes.iter().map(|b| char::from(*b)).collect()
    }
}

/// Every form field, with the kind and value it may take from its parent.
struct Field {
    id: ObjectId,
    name: String,
    is_signature: bool,
    value: Option<ObjectId>,
}

fn fields(doc: &Document) -> Vec<Field> {
    fn walk(doc: &Document, id: ObjectId, inherited: bool, seen: &mut HashSet<ObjectId>, out: &mut Vec<Field>) {
        if !seen.insert(id) {
            return;
        }
        let Ok(dict) = doc.get_dictionary(id) else {
            return;
        };
        let is_signature = match sub(doc, dict, b"FT") {
            Some(Object::Name(n)) => n == b"Sig",
            _ => inherited,
        };
        out.push(Field {
            id,
            name: text(doc, dict, b"T"),
            is_signature,
            value: dict.get(b"V").and_then(Object::as_reference).ok(),
        });
        if let Some(Object::Array(kids)) = sub(doc, dict, b"Kids") {
            for kid in kids.iter().filter_map(|k| k.as_reference().ok()) {
                walk(doc, kid, is_signature, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    let form = doc.catalog().ok().and_then(|c| sub(doc, c, b"AcroForm")).and_then(|f| f.as_dict().ok());
    if let Some(Object::Array(roots)) = form.and_then(|f| sub(doc, f, b"Fields")) {
        let mut seen = HashSet::new();
        for id in roots.iter().filter_map(|r| r.as_reference().ok()) {
            walk(doc, id, false, &mut seen, &mut out);
        }
    }
    out
}

/// Whether the file might hold a signature. Quick enough to ask of every file.
pub fn has_signatures(file: &[u8]) -> bool {
    find(file, b"/ByteRange").is_some()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let mut from = 0;
    while let Some(at) = haystack.get(from..)?.iter().position(|b| *b == first) {
        if haystack[from + at..].starts_with(needle) {
            return Some(from + at);
        }
        from += at + 1;
    }
    None
}

fn is_locked(doc: &Document) -> bool {
    let docmdp = || {
        let perms = sub(doc, doc.catalog().ok()?, b"Perms")?.as_dict().ok()?;
        sub(doc, perms, b"DocMDP")?.as_dict().ok()
    };
    docmdp().is_some_and(|sig| allows_no_changes(doc, sig))
}

fn allows_no_changes(doc: &Document, sig: &Dictionary) -> bool {
    let Some(Object::Array(refs)) = sub(doc, sig, b"Reference") else {
        return false;
    };
    refs.iter().filter_map(|r| follow(doc, Some(r))?.as_dict().ok()).any(|r| {
        matches!(sub(doc, r, b"TransformMethod"), Some(Object::Name(n)) if n == b"DocMDP")
            && sub(doc, r, b"TransformParams")
                .and_then(|p| p.as_dict().ok())
                .is_some_and(|p| matches!(sub(doc, p, b"P"), Some(Object::Integer(1))))
    })
}

/// A page attribute, which may be set on a parent of the page.
fn page_attribute<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut id = page;
    for _ in 0..64 {
        let dict = doc.get_dictionary(id).ok()?;
        if let Some(found) = sub(doc, dict, key) {
            return Some(found);
        }
        id = dict.get(b"Parent").ok()?.as_reference().ok()?;
    }
    None
}

fn numbers(doc: &Document, object: Option<&Object>) -> Option<[f32; 4]> {
    let Object::Array(items) = object? else {
        return None;
    };
    let v: Vec<f32> = items.iter().filter_map(|n| follow(doc, Some(n))?.as_float().ok()).collect();
    let [a, b, c, d] = *v.first_chunk::<4>()?;
    Some([a.min(c), b.min(d), a.max(c), b.max(d)])
}

fn page_frame(doc: &Document, page: ObjectId) -> PageFrame {
    let media = numbers(doc, page_attribute(doc, page, b"MediaBox")).unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop = numbers(doc, page_attribute(doc, page, b"CropBox")).unwrap_or(media);
    let both = [crop[0].max(media[0]), crop[1].max(media[1]), crop[2].min(media[2]), crop[3].min(media[3])];
    let [l, b, r, t] = if both[2] > both[0] && both[3] > both[1] { both } else { media };
    let turned = page_attribute(doc, page, b"Rotate").and_then(|r| r.as_i64().ok()).unwrap_or(0);
    PageFrame { left: l, bottom: b, width: r - l, height: t - b, quarter_turns: (turned.rem_euclid(360) / 90) as u8 }
}

/// Signature fields nobody has signed yet: the page each is on and its place there.
fn empty_fields(doc: &Document) -> Vec<(ObjectId, PageIndex, PageRect)> {
    let open: HashSet<ObjectId> =
        fields(doc).into_iter().filter(|f| f.is_signature && f.value.is_none()).map(|f| f.id).collect();
    if open.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (number, page) in doc.get_pages() {
        let annots = doc.get_dictionary(page).ok().and_then(|p| sub(doc, p, b"Annots"));
        let Some(Object::Array(annots)) = annots else {
            continue;
        };
        for id in annots.iter().filter_map(|a| a.as_reference().ok()).filter(|id| open.contains(id)) {
            let rect = doc.get_dictionary(id).ok().and_then(|w| numbers(doc, sub(doc, w, b"Rect")));
            let parent_signed = doc
                .get_dictionary(id)
                .ok()
                .and_then(|w| sub(doc, w, b"Parent")?.as_dict().ok())
                .is_some_and(|p| p.has(b"V"));
            if let Some(rect) = rect.filter(|r| r[2] - r[0] > 1.0 && r[3] - r[1] > 1.0)
                && !parent_signed
            {
                let page_index = PageIndex::new(number.saturating_sub(1));
                out.push((id, page_index, page_frame(doc, page).rect_from_pdf(rect)));
            }
        }
    }
    out
}

/// The first field in the file that is waiting for a signature.
pub fn empty_signature_field(file: &[u8]) -> Option<(PageIndex, PageRect)> {
    // Most files have none, and parsing a large one takes a moment.
    let doc = load(file).ok()?;
    empty_fields(&doc).first().map(|(_, page, rect)| (*page, *rect))
}

fn overlap(a: PageRect, b: PageRect) -> f32 {
    let w = a.right().min(b.right()) - a.x.max(b.x);
    let h = a.bottom().min(b.bottom()) - a.y.max(b.y);
    if w <= 0.0 || h <= 0.0 { 0.0 } else { w * h / (a.width * a.height).min(b.width * b.height).max(0.01) }
}

pub struct Prepared {
    file: Vec<u8>,
    /// Where the signature goes, from its `<` to just past its `>`.
    gap: (usize, usize),
}

impl Prepared {
    pub fn signed_content(&self) -> Vec<u8> {
        [&self.file[..self.gap.0], &self.file[self.gap.1..]].concat()
    }

    pub fn finish(mut self, signature: &[u8]) -> Result<Vec<u8>, SignError> {
        if signature.len() > SIGNATURE_BYTES {
            return Err(SignError::Pdf("This certificate is too large to fit in the PDF.".to_string()));
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for (i, byte) in signature.iter().enumerate() {
            let at = self.gap.0 + 1 + i * 2;
            self.file[at] = HEX[usize::from(byte >> 4)];
            self.file[at + 1] = HEX[usize::from(byte & 15)];
        }
        Ok(self.file)
    }
}

/// Copy an object of the file into the update, ready to be changed.
fn revise(inc: &mut IncrementalDocument, id: ObjectId) -> Result<&mut Dictionary, SignError> {
    inc.opt_clone_object_to_new_document(id).map_err(pdf_error)?;
    inc.new_document.get_object_mut(id).and_then(Object::as_dict_mut).map_err(pdf_error)
}

/// Add `item` to the array at `key`, which may be stored as an object of its own.
fn append(inc: &mut IncrementalDocument, owner: ObjectId, key: &[u8], item: ObjectId) -> Result<(), SignError> {
    let mut items = {
        let doc = inc.get_prev_documents();
        let old = doc.get_dictionary(owner).ok().and_then(|d| sub(doc, d, key));
        old.and_then(|o| o.as_array().ok()).cloned().unwrap_or_default()
    };
    items.push(Object::Reference(item));
    revise(inc, owner)?.set(key, Object::Array(items));
    Ok(())
}

pub fn prepare(file: &[u8], request: &SignRequest) -> Result<Prepared, SignError> {
    let doc = load(file)?;
    if doc.xref_start == 0 {
        return Err(SignError::Damaged);
    }
    if is_locked(&doc) {
        return Err(SignError::Locked);
    }
    let known = fields(&doc);
    let already_signed = known.iter().any(|f| f.is_signature && f.value.is_some());
    let root = doc.trailer.get(b"Root").and_then(Object::as_reference).map_err(pdf_error)?;
    let pages = doc.get_pages();
    let page_number = request.appearance.as_ref().map_or(0, |a| a.page.0) + 1;
    let page = *pages.get(&page_number).ok_or(SignError::Damaged)?;
    let frame = page_frame(&doc, page);
    // Sign in the field the document provides, when that is where the signature was put.
    let waiting = request.appearance.as_ref().and_then(|a| {
        empty_fields(&doc).into_iter().find(|(_, p, r)| *p == a.page && overlap(*r, a.rect) > 0.5).map(|f| f.0)
    });

    let mut inc = IncrementalDocument::create_from(file.to_vec(), doc);
    // Points at a table this update does not have.
    inc.new_document.trailer.remove(b"XRefStm");

    let mut sig = dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "SubFilter" => "adbe.pkcs7.detached",
        "ByteRange" => vec![0.into(), UNKNOWN.into(), UNKNOWN.into(), UNKNOWN.into()],
        "Contents" => Object::String(vec![0; SIGNATURE_BYTES], StringFormat::Hexadecimal),
        "M" => Object::string_literal(format!("D:{}Z", utc_digits(request.signed_at))),
        "Name" => text_string(&request.name),
    };
    for (key, value) in [("Reason", &request.reason), ("Location", &request.location)] {
        if !value.trim().is_empty() {
            sig.set(key, text_string(value.trim()));
        }
    }
    let lock = request.lock && !already_signed;
    if lock {
        sig.set("Reference", vec![Object::Dictionary(dictionary! {
            "Type" => "SigRef",
            "TransformMethod" => "DocMDP",
            "TransformParams" => dictionary! { "Type" => "TransformParams", "P" => 1, "V" => "1.2" },
        })]);
    }
    let sig = inc.new_document.add_object(sig);

    // Its look on the page.
    let mut look = String::new();
    let mut rect = [0.0_f32; 4];
    if let Some(a) = &request.appearance {
        rect = frame.rect_to_pdf(a.rect);
        for layer in &a.layers {
            let [r, g, b] = layer.color.map(|c| f32::from(c) / 255.0);
            look.push_str(&format!("{r:.3} {g:.3} {b:.3} rg\n"));
            for seg in &layer.segs {
                look.push_str(&match seg.map(|x, y| frame.to_pdf(x, y)) {
                    PathSeg::Move(x, y) => format!("{x:.2} {y:.2} m\n"),
                    PathSeg::Line(x, y) => format!("{x:.2} {y:.2} l\n"),
                    PathSeg::Curve([a, b, c, d, e, f]) => {
                        format!("{a:.2} {b:.2} {c:.2} {d:.2} {e:.2} {f:.2} c\n")
                    }
                    PathSeg::Close => "h\n".to_string(),
                });
            }
            look.push_str("f\n");
        }
    }
    let bounds: Object = Object::Array(rect.iter().map(|v| Object::Real(f64::from(*v))).collect());
    let mut look = Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bounds.clone(), "Resources" => dictionary! {} },
        look.into_bytes(),
    );
    let _ = look.compress();
    let look = inc.new_document.add_object(look);

    let mark = |w: &mut Dictionary| {
        w.set("AP", dictionary! { "N" => look });
        w.set("Rect", bounds.clone());
        // Printed, and not to be moved or deleted.
        w.set("F", 132);
    };
    if let Some(widget) = waiting {
        mark(revise(&mut inc, widget)?);
        let holder = {
            let doc = inc.get_prev_documents();
            let w = doc.get_dictionary(widget).map_err(pdf_error)?;
            match w.get(b"Parent").and_then(Object::as_reference) {
                Ok(parent) if !w.has(b"T") => parent,
                _ => widget,
            }
        };
        revise(&mut inc, holder)?.set("V", sig);
    } else {
        let taken: HashSet<&str> = known.iter().map(|f| f.name.as_str()).collect();
        let name = (1..).map(|n| format!("Signature{n}")).find(|n| !taken.contains(n.as_str())).unwrap_or_default();
        let mut widget = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Sig",
            "T" => text_string(&name),
            "V" => sig,
            "P" => page,
        };
        mark(&mut widget);
        let widget = inc.new_document.add_object(widget);
        append(&mut inc, page, b"Annots", widget)?;

        let form = {
            let doc = inc.get_prev_documents();
            doc.get_dictionary(root).ok().and_then(|c| c.get(b"AcroForm").ok()).cloned()
        };
        match form {
            Some(Object::Reference(form)) => append(&mut inc, form, b"Fields", widget)?,
            other => {
                let mut form = match other {
                    Some(Object::Dictionary(d)) => d,
                    _ => Dictionary::new(),
                };
                let doc = inc.get_prev_documents();
                let mut list =
                    sub(doc, &form, b"Fields").and_then(|f| f.as_array().ok()).cloned().unwrap_or_default();
                list.push(widget.into());
                form.set("Fields", list);
                revise(&mut inc, root)?.set("AcroForm", form);
            }
        }
    }
    // Tell other apps that saving must append, or the signature breaks.
    let form = inc.new_document.get_dictionary(root).or_else(|_| inc.get_prev_documents().get_dictionary(root));
    match form.ok().and_then(|c| c.get(b"AcroForm").ok()).cloned() {
        Some(Object::Reference(form)) => revise(&mut inc, form)?.set("SigFlags", 3),
        Some(Object::Dictionary(mut form)) => {
            form.set("SigFlags", 3);
            revise(&mut inc, root)?.set("AcroForm", form);
        }
        _ => {}
    }
    if lock {
        revise(&mut inc, root)?.set("Perms", dictionary! { "DocMDP" => sig });
    }

    let mut out = Vec::with_capacity(file.len() + 64 * 1024);
    inc.save_to(&mut out).map_err(pdf_error)?;
    place_byte_range(out, file.len())
}

/// Fill in which bytes the signature covers: all of them, except the signature itself.
fn place_byte_range(mut out: Vec<u8>, old_len: usize) -> Result<Prepared, SignError> {
    let lost = || SignError::Pdf("This PDF could not be signed.".to_string());
    let hex = 2 * SIGNATURE_BYTES;
    let blank = [&b"<"[..], &vec![b'0'; hex], b">"].concat();
    let start = old_len + find(&out[old_len..], &blank).ok_or_else(lost)?;
    let end = start + blank.len();
    let range = old_len + find(&out[old_len..], b"/ByteRange").ok_or_else(lost)?;
    let open = range + find(&out[range..], b"[").ok_or_else(lost)?;
    let close = open + find(&out[open..], b"]").ok_or_else(lost)?;
    let text = format!("[0 {start} {end} {}", out.len() - end);
    if text.len() > close - open {
        return Err(lost());
    }
    out[open..close].fill(b' ');
    out[open..open + text.len()].copy_from_slice(text.as_bytes());
    Ok(Prepared { file: out, gap: (start, end) })
}

pub struct FoundSignature {
    pub name: String,
    pub reason: String,
    pub location: String,
    pub locks: bool,
    pub supported: bool,
    pub signature: Vec<u8>,
    /// The bytes it covers. `None` if it leaves out more than itself.
    pub content: Option<Vec<u8>>,
    pub added_to: bool,
}

pub fn signatures(file: &[u8]) -> Result<Vec<FoundSignature>, SignError> {
    if !has_signatures(file) {
        return Ok(Vec::new());
    }
    let doc = Document::load_mem(file).map_err(|_| SignError::Damaged)?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in fields(&doc).into_iter().filter(|f| f.is_signature).filter_map(|f| f.value) {
        let Some(sig) = doc.get_dictionary(id).ok().filter(|_| seen.insert(id)) else {
            continue;
        };
        let supported = matches!(sub(&doc, sig, b"SubFilter"), Some(Object::Name(n))
            if n == b"adbe.pkcs7.detached" || n == b"ETSI.CAdES.detached");
        let range: Vec<usize> = sub(&doc, sig, b"ByteRange")
            .and_then(|r| r.as_array().ok())
            .map(|r| r.iter().filter_map(|n| usize::try_from(n.as_i64().ok()?).ok()).collect())
            .unwrap_or_default();
        let covered = covered(file, &range);
        out.push((range.iter().skip(2).sum::<usize>(), FoundSignature {
            name: text(&doc, sig, b"Name"),
            reason: text(&doc, sig, b"Reason"),
            location: text(&doc, sig, b"Location"),
            locks: allows_no_changes(&doc, sig),
            supported,
            added_to: covered.as_ref().is_some_and(|c| c.added_to),
            // Taken from the gap itself, so nothing can hide next to it.
            signature: covered.as_ref().map(|c| c.signature.clone()).unwrap_or_default(),
            content: covered.map(|c| c.content),
        }));
    }
    out.sort_by_key(|(end, _)| *end);
    Ok(out.into_iter().map(|(_, s)| s).collect())
}

struct Covered {
    content: Vec<u8>,
    signature: Vec<u8>,
    added_to: bool,
}

fn covered(file: &[u8], range: &[usize]) -> Option<Covered> {
    let [0, first, second, len] = *range else {
        return None;
    };
    let end = second.checked_add(len).filter(|e| *e <= file.len() && first < second)?;
    let hex = file[first..second].strip_prefix(b"<")?.strip_suffix(b">")?;
    let digits: Vec<u8> = hex
        .iter()
        .filter(|b| !b.is_ascii_whitespace())
        .map(|b| char::from(*b).to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    Some(Covered {
        content: [&file[..first], &file[second..end]].concat(),
        signature: digits.chunks(2).map(|c| c[0] << 4 | c.get(1).copied().unwrap_or(0)).collect(),
        added_to: file[end..].iter().any(|b| !b.is_ascii_whitespace()),
    })
}
