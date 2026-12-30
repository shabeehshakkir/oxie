//! Makes a smaller copy of a PDF.
//!
//! Text and drawings are never touched. Pictures with more detail than their size on the page
//! needs are scaled down, and everything is packed more tightly. Whatever is not understood
//! completely stays exactly as it is.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use lopdf::content::Content;
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId, SaveOptions, Stream};
use oxie_core::EngineError;
use parking_lot::Mutex;

use crate::picture::{Picture, jpeg_size};
use crate::redact_content::{IDENTITY, Matrix, concat, numbers, page_resources};

const MAX_CONTENT_BYTES: usize = 256 * 1024 * 1024;
const MAX_PIXELS: usize = 120_000_000;
const MAX_DEPTH: usize = 8;
/// Enough drawings inside drawings; a page beyond that keeps its pictures.
const MAX_FORMS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Balanced,
    Small,
}

impl Quality {
    pub const ALL: [Self; 3] = [Self::High, Self::Balanced, Self::Small];

    /// Pixels per inch on the page.
    pub fn dpi(self) -> f64 {
        match self {
            Self::High => 220.0,
            Self::Balanced => 150.0,
            Self::Small => 100.0,
        }
    }

    fn jpeg(self) -> f64 {
        match self {
            Self::High => 0.8,
            Self::Balanced => 0.6,
            Self::Small => 0.4,
        }
    }
}

/// Lets another thread watch the work and stop it.
#[derive(Debug, Default)]
pub struct Progress {
    pub stop: AtomicBool,
    /// Out of 1000.
    pub done: AtomicU32,
}

fn failed(what: &str) -> EngineError {
    EngineError::Edit(what.to_string())
}

/// A smaller version of `bytes`, or `None` if it cannot be made smaller. A PDF with a password
/// keeps it.
pub fn compress_pdf(
    bytes: &[u8],
    password: Option<&str>,
    quality: Quality,
    progress: &Progress,
) -> Result<Option<Vec<u8>>, EngineError> {
    let read = match password {
        Some(password) => Document::load_mem_with_options(bytes, LoadOptions::with_password(password)),
        None => Document::load_mem(bytes),
    };
    let mut doc = read.map_err(|e| failed(&format!("The PDF could not be read: {e}")))?;
    if doc.is_encrypted() {
        return Err(failed("The PDF is protected."));
    }
    let lock = doc.encryption_state.take();
    let pages = doc.get_pages().len();
    if pages == 0 {
        return Err(failed("The PDF could not be read."));
    }

    shrink_pictures(&mut doc, quality, progress)?;
    drop_extras(&mut doc);
    pack_streams(&mut doc);
    merge_copies(&mut doc);
    doc.prune_objects();

    let mut out = Vec::new();
    let saved = if let Some(state) = lock {
        doc.encrypt(&state).map_err(|e| failed(&format!("The copy could not be locked: {e}")))?;
        doc.save_to(&mut out)
    } else {
        let options = SaveOptions::builder().use_object_streams(true).use_xref_streams(true).compression_level(9);
        doc.save_with_options(&mut out, options.build())
    };
    saved.map_err(|e| failed(&format!("The copy could not be written: {e}")))?;
    progress.done.store(1000, Ordering::Relaxed);
    Ok((out.len() < bytes.len()).then_some(out))
}

/// How large, in inches, each picture is drawn at most.
#[derive(Default)]
struct Sizes {
    drawn: HashMap<ObjectId, (f64, f64)>,
    /// Pictures that are used in ways that were not followed.
    leave: HashSet<ObjectId>,
    /// Drawings that were followed.
    seen: HashSet<ObjectId>,
    forms: usize,
}

impl Sizes {
    fn of(doc: &Document) -> Self {
        let mut sizes = Self::default();
        for page in doc.get_pages().into_values() {
            let Some(resources) = page_resources(doc, page) else { continue };
            let unit = doc
                .get_dictionary(page)
                .ok()
                .and_then(|d| d.get_deref(b"UserUnit", doc).ok()?.as_float_f64().ok())
                .filter(|u| *u > 0.0)
                .unwrap_or(1.0);
            let start = [unit, 0.0, 0.0, unit, 0.0, 0.0];
            let content = doc.get_page_content_with_limit(page, MAX_CONTENT_BYTES);
            let walked = content.ok().and_then(|c| sizes.walk(doc, resources, &c, start, 0));
            if walked.is_none() {
                sizes.leave_all(doc, resources, 0);
            }
        }
        // Notes, patterns and the like draw at sizes of their own.
        for (id, object) in &doc.objects {
            let Object::Stream(s) = object else { continue };
            if !sizes.seen.contains(id)
                && let Some(resources) = s.dict.get_deref(b"Resources", doc).ok().and_then(|r| r.as_dict().ok())
            {
                sizes.leave_all(doc, resources, 0);
            }
        }
        sizes
    }

    fn leave_all(&mut self, doc: &Document, resources: &Dictionary, depth: usize) {
        for (_, object) in xobjects(doc, resources).into_iter().flatten() {
            let Ok(id) = object.as_reference() else { continue };
            let Some(stream) = doc.get_object(id).ok().and_then(|o| o.as_stream().ok()) else { continue };
            if is_name(&stream.dict, b"Subtype", b"Image") {
                self.leave.insert(id);
            } else if depth < MAX_DEPTH
                && let Some(inner) = stream.dict.get_deref(b"Resources", doc).ok().and_then(|r| r.as_dict().ok())
            {
                self.leave_all(doc, inner, depth + 1);
            }
        }
    }

    fn walk(
        &mut self,
        doc: &Document,
        resources: &Dictionary,
        content: &[u8],
        start: Matrix,
        depth: usize,
    ) -> Option<()> {
        self.forms += 1;
        if depth > MAX_DEPTH || self.forms > MAX_FORMS {
            return None;
        }
        // Most pages have no pictures, and need not be read.
        let objects = xobjects(doc, resources);
        if objects.is_none_or(Dictionary::is_empty) {
            return Some(());
        }
        let content = Content::decode(content).ok()?;
        let (mut now, mut saved) = (start, Vec::new());
        for op in &content.operations {
            match op.operator.as_str() {
                "q" => saved.push(now),
                "Q" => now = saved.pop().unwrap_or(now),
                "cm" => now = concat(numbers_of(&op.operands)?, now),
                "Do" => {
                    let name = op.operands.first()?.as_name().ok()?;
                    let Some(id) = objects.and_then(|o| o.get(name).ok()?.as_reference().ok()) else { continue };
                    let Some(stream) = doc.get_object(id).ok().and_then(|o| o.as_stream().ok()) else { continue };
                    if is_name(&stream.dict, b"Subtype", b"Image") {
                        let inches = |a: f64, b: f64| a.hypot(b) / 72.0;
                        let (w, h) = (inches(now[0], now[1]), inches(now[2], now[3]));
                        let most = self.drawn.entry(id).or_default();
                        *most = (most.0.max(w), most.1.max(h));
                    } else {
                        self.seen.insert(id);
                        let own = stream.dict.get_deref(b"Matrix", doc).ok().and_then(numbers).unwrap_or(IDENTITY);
                        let inner = stream.dict.get_deref(b"Resources", doc).ok().and_then(|r| r.as_dict().ok());
                        let inside = stream.get_plain_content_with_limit(MAX_CONTENT_BYTES).ok()?;
                        self.walk(doc, inner.unwrap_or(resources), &inside, concat(own, now), depth + 1)?;
                    }
                }
                _ => {}
            }
        }
        Some(())
    }
}

fn numbers_of(operands: &[Object]) -> Option<Matrix> {
    numbers(&Object::Array(operands.to_vec()))
}

fn xobjects<'a>(doc: &'a Document, resources: &'a Dictionary) -> Option<&'a Dictionary> {
    resources.get_deref(b"XObject", doc).ok()?.as_dict().ok()
}

/// Whether the values of a picture mean what they do without `Decode`.
fn is_usual(decode: &Object) -> bool {
    let (pairs, rest) = decode.as_array().map_or((&[][..], &[][..]), |a| a.as_chunks::<2>());
    let is = |o: &Object, value: f32| o.as_float().is_ok_and(|v| v == value);
    !pairs.is_empty() && rest.is_empty() && pairs.iter().all(|[low, high]| is(low, 0.0) && is(high, 1.0))
}

fn is_name(dict: &Dictionary, key: &[u8], value: &[u8]) -> bool {
    dict.get(key).and_then(Object::as_name).is_ok_and(|n| n == value)
}

/// 1 for gray and 3 for red, green and blue. Other color systems are left alone.
fn channels(doc: &Document, dict: &Dictionary) -> Option<usize> {
    let space = dict.get_deref(b"ColorSpace", doc).ok()?;
    if let Ok(name) = space.as_name() {
        return match name {
            b"DeviceGray" => Some(1),
            b"DeviceRGB" => Some(3),
            _ => None,
        };
    }
    let list = space.as_array().ok()?;
    match list.first()?.as_name().ok()? {
        b"CalGray" => Some(1),
        b"CalRGB" => Some(3),
        b"ICCBased" => {
            let profile = doc.dereference(list.get(1)?).ok()?.1.as_stream().ok()?;
            match profile.dict.get_deref(b"N", doc).ok()?.as_i64().ok()? {
                1 => Some(1),
                3 => Some(3),
                _ => None,
            }
        }
        _ => None,
    }
}

/// One picture and what there is to know about it.
struct Job<'a> {
    id: ObjectId,
    stream: &'a Stream,
    /// Inches on the page.
    drawn: (f64, f64),
    /// It says how see-through another picture is, where the marks of JPEG would show.
    exact: bool,
}

fn shrink_pictures(doc: &mut Document, quality: Quality, progress: &Progress) -> Result<(), EngineError> {
    let sizes = Sizes::of(doc);
    let mut jobs: BTreeMap<ObjectId, Job> = BTreeMap::new();
    let picture = |id: ObjectId| doc.get_object(id).ok()?.as_stream().ok();
    for (&id, &drawn) in &sizes.drawn {
        if sizes.leave.contains(&id) {
            continue;
        }
        let Some(stream) = picture(id) else { continue };
        let mask = stream.dict.get(b"SMask").and_then(Object::as_reference).ok();
        let mask = mask.and_then(|m| Some((m, picture(m)?)));
        // The colors were made for exactly this mask.
        if mask.is_some_and(|(_, m)| m.dict.has(b"Matte")) {
            continue;
        }
        if let Some((id, stream)) = mask.filter(|(id, _)| !sizes.leave.contains(id)) {
            let job = jobs.entry(id).or_insert(Job { id, stream, drawn, exact: true });
            job.drawn = (job.drawn.0.max(drawn.0), job.drawn.1.max(drawn.1));
        }
        let job = jobs.entry(id).or_insert(Job { id, stream, drawn, exact: false });
        job.drawn = (job.drawn.0.max(drawn.0), job.drawn.1.max(drawn.1));
    }

    let jobs: Vec<Job> = jobs.into_values().collect();
    let (next, finished) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let smaller = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4).min(jobs.len());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if progress.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(stream) = in_pool(|| shrink(doc, job, quality)) {
                        smaller.lock().push((job.id, stream));
                    }
                    let done = finished.fetch_add(1, Ordering::Relaxed) + 1;
                    progress.done.fetch_max((done * 900 / jobs.len()) as u32, Ordering::Relaxed);
                }
            });
        }
    });
    if progress.stop.load(Ordering::Relaxed) {
        return Err(failed("Stopped."));
    }
    drop(jobs);
    for (id, stream) in smaller.into_inner() {
        doc.objects.insert(id, Object::Stream(stream));
    }
    Ok(())
}

/// ImageIO leaves things behind that only go with the pool around it.
fn in_pool<T>(work: impl FnOnce() -> T) -> T {
    objc2::rc::autoreleasepool(|_| work())
}

fn shrink(doc: &Document, job: &Job, quality: Quality) -> Option<Stream> {
    let dict = &job.stream.dict;
    let whole = |key: &[u8]| usize::try_from(dict.get_deref(key, doc).ok()?.as_i64().ok()?).ok();
    let (width, height) = (whole(b"Width")?, whole(b"Height")?);
    if width.checked_mul(height)? > MAX_PIXELS || width < 16 || height < 16 {
        return None;
    }
    let plain = whole(b"BitsPerComponent").is_none_or(|b| b == 8)
        && !matches!(dict.get(b"ImageMask"), Ok(Object::Boolean(true)))
        && dict.get_deref(b"Decode", doc).map_or(true, is_usual)
        // Colors that stand for see-through would no longer match.
        && !matches!(dict.get_deref(b"Mask", doc), Ok(Object::Array(_)));
    if !plain {
        return None;
    }
    let channels = channels(doc, dict)?;
    let is_jpeg = match job.stream.filters() {
        Ok(f) if f == [b"DCTDecode"] || f == [b"DCT"] => true,
        Ok(f) if f.iter().all(|f| matches!(*f, b"FlateDecode" | b"Fl" | b"LZWDecode" | b"ASCII85Decode" | b"RunLengthDecode")) => false,
        Err(_) => false,
        _ => return None,
    };

    // The same scale both ways, so that nothing is stretched.
    let needed = |inches: f64, pixels: usize| inches * quality.dpi() / pixels as f64;
    let scale = needed(job.drawn.0, width).max(needed(job.drawn.1, height));
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let scale = if scale < 0.8 { scale } else { 1.0 };
    let at = |pixels: usize| ((pixels as f64 * scale).ceil() as usize).max(1);
    let (new_width, new_height) = (at(width), at(height));
    if job.exact && scale == 1.0 {
        return None;
    }

    let picture = if is_jpeg {
        // Another reading of the colors would be needed for these.
        if jpeg_size(&job.stream.content)? != (width, height, channels) || dict.has(b"DecodeParms") {
            return None;
        }
        Picture::from_jpeg(&job.stream.content)?
    } else {
        let samples = job.stream.get_plain_content_with_limit(width * height * channels + 65_536).ok()?;
        Picture::from_samples(&samples, width, height, channels)?
    };
    if (picture.width, picture.height, picture.channels) != (width, height, channels) {
        return None;
    }

    let scaled = if scale == 1.0 { None } else { Some(picture.scaled(new_width, new_height)?) };
    let picture = match &scaled {
        Some(samples) => Picture::from_samples(samples, new_width, new_height, channels)?,
        None => picture,
    };
    let mut new = Stream::new(dict.clone(), Vec::new());
    new.dict.set("Width", new_width as i64);
    new.dict.set("Height", new_height as i64);
    new.dict.set("BitsPerComponent", 8);
    new.dict.remove(b"DecodeParms");
    new.dict.remove(b"Filter");
    // Drawings and screenshots pack well without loss, and stay crisp that way.
    let packed = if is_jpeg { None } else { scaled }.map(|samples| {
        let mut packed = new.clone();
        packed.set_content(samples);
        let _ = packed.compress();
        packed
    });
    // A picture that is not packed yet has to be beaten by more than packing it.
    let old_len = if job.stream.filters().is_ok_and(|f| !f.is_empty()) {
        job.stream.content.len()
    } else {
        let mut old = job.stream.clone();
        let _ = old.compress();
        old.content.len()
    };
    if !job.exact {
        let quality = if is_jpeg || scale < 1.0 { quality.jpeg() } else { quality.jpeg().max(0.7) };
        new.dict.set("Filter", "DCTDecode");
        new.set_content(picture.to_jpeg(quality)?);
        if let Some(packed) = packed {
            let crisp = packed.content.len() <= new.content.len() * 13 / 10;
            new = if crisp { packed } else { new };
        }
    } else {
        // A mask that was a JPEG stays one, or it would grow.
        new = match packed {
            Some(packed) => packed,
            None => {
                new.dict.set("Filter", "DCTDecode");
                new.set_content(picture.to_jpeg(0.85)?);
                new
            }
        };
    }
    // Losing detail has to be worth it. Without scaling, a lossless picture has to gain a lot.
    let worth = if scale < 1.0 { 90 } else if is_jpeg { 85 } else { 50 };
    (new.content.len() * 100 < old_len * worth).then_some(new)
}

/// Little pictures of the pages, and the private data of the apps that made the file.
fn drop_extras(doc: &mut Document) {
    for page in doc.get_pages().into_values() {
        if let Ok(dict) = doc.get_dictionary_mut(page) {
            dict.remove(b"Thumb");
            dict.remove(b"PieceInfo");
        }
    }
    if let Ok(catalog) = doc.catalog_mut() {
        catalog.remove(b"PieceInfo");
    }
}

/// Pack what is not packed, or packed in an old way.
fn pack_streams(doc: &mut Document) {
    for object in doc.objects.values_mut() {
        let Object::Stream(stream) = object else { continue };
        // Other apps look for this in plain text.
        if is_name(&stream.dict, b"Type", b"Metadata") {
            continue;
        }
        let old = |f: &&[u8]| matches!(*f, b"LZWDecode" | b"ASCII85Decode" | b"ASCIIHexDecode" | b"RunLengthDecode");
        let filters = stream.filters().unwrap_or_default();
        let known = |f: &&[u8]| old(f) || *f == b"FlateDecode";
        if filters.is_empty() {
            if !stream.dict.has(b"Filter") {
                let _ = stream.compress();
            }
        } else if filters.iter().any(old)
            && filters.iter().all(known)
            && let Ok(plain) = stream.get_plain_content_with_limit(MAX_CONTENT_BYTES)
        {
            let mut packed = stream.clone();
            packed.set_plain_content(plain);
            let _ = packed.compress();
            if packed.content.len() < stream.content.len() {
                *stream = packed;
            }
        }
    }
}

/// Keep one of each font, picture and color profile. Merged PDFs often repeat them.
fn merge_copies(doc: &mut Document) {
    let shared = |d: &Dictionary| {
        is_name(d, b"Subtype", b"Image")
            || d.has(b"Length1")
            || [&b"Type1C"[..], b"CIDFontType0C", b"OpenType"].iter().any(|n| is_name(d, b"Subtype", n))
            || (d.has(b"N") && !d.has(b"Type"))
    };
    let mut first: HashMap<u64, Vec<ObjectId>> = HashMap::new();
    let mut same: HashMap<ObjectId, ObjectId> = HashMap::new();
    for (&id, object) in &doc.objects {
        let Object::Stream(s) = object else { continue };
        if !shared(&s.dict) {
            continue;
        }
        let mut hash = DefaultHasher::new();
        s.content.hash(&mut hash);
        let known = first.entry(hash.finish()).or_default();
        let equal = |other: &&ObjectId| {
            let Some(Object::Stream(o)) = doc.objects.get(other) else { return false };
            o.content == s.content && o.dict == s.dict
        };
        match known.iter().find(equal) {
            Some(&other) => {
                same.insert(id, other);
            }
            None => known.push(id),
        }
    }
    if same.is_empty() {
        return;
    }
    for object in doc.objects.values_mut() {
        point_to(object, &same);
    }
}

fn point_to(object: &mut Object, same: &HashMap<ObjectId, ObjectId>) {
    match object {
        Object::Reference(id) => *id = *same.get(id).unwrap_or(id),
        Object::Array(list) => list.iter_mut().for_each(|o| point_to(o, same)),
        Object::Dictionary(dict) => dict.iter_mut().for_each(|(_, o)| point_to(o, same)),
        Object::Stream(stream) => stream.dict.iter_mut().for_each(|(_, o)| point_to(o, same)),
        _ => {}
    }
}
