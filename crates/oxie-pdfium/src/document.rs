use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;
use crate::word::FlatCopy;
use oxie_core::word;
use oxie_core::{
    Control, ControlAction, ControlKind, DocumentCommand, DocumentMetadata, EngineError, Export, InvalidationScope,
    MutationSummary, OcrMode, PageReading, OutlineItem, PageFormLayout, PageFrame, PageIndex, PageLink, PageMarkup, PageRect, PageRotation, PageSize,
    PageText, PdfDocumentSession, PixelSize, RedactionRegion, RenderOutcome, SaveMode, SaveOutcome, TileRenderRequest,
};

use crate::bindings::{
    FPDF_BOOKMARK, FPDF_DOCUMENT, FPDF_ERR_FILE, FPDF_ERR_FORMAT, FPDF_ERR_PASSWORD,
    FPDF_ERR_SECURITY, FPDF_FORMFILLINFO, FPDF_FORMHANDLE, FS_SIZEF, PDFACTION_GOTO, PdfiumLib,
    decode_utf16le_nul,
};
use crate::edit::Clearing;
use crate::redact_content::{Purpose, cut_text};
use crate::render::OpenPages;
use crate::{control, edit, form, markup, ocr, render, security, text};

const MAX_UNDO_STEPS: usize = 20;
const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_SINGLE_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const MAX_OCR_CACHE_PAGES: usize = 64;

enum PdfBacking {
    Mmap(Mmap),
    Owned(Vec<u8>),
}

impl PdfBacking {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Mmap(m) => m,
            Self::Owned(v) => v,
        }
    }
}

struct HistorySnapshot {
    label: String,
    rev: u64,
    bytes: Vec<u8>,
}

/// Open PDFium document backed by a zero-copy memory mapping (or owned bytes after Undo/Redo).
///
/// Field drop order matters: `doc` MUST be closed before `backing` is dropped/unmapped.
/// We enforce this explicitly in `Drop` and `reload_from_backing`.
pub struct PdfiumDocumentSession {
    lib: Arc<PdfiumLib>,
    doc: FPDF_DOCUMENT,
    form_handle: FPDF_FORMHANDLE,
    form_info: Box<FPDF_FORMFILLINFO>,
    backing: PdfBacking,
    password: Option<CString>,
    metadata: DocumentMetadata,
    page_sizes: Vec<PageSize>,
    outline: Vec<OutlineItem>,
    current_rev: u64,
    next_rev: u64,
    clean_rev: Option<u64>,
    undo_stack: VecDeque<HistorySnapshot>,
    redo_stack: VecDeque<HistorySnapshot>,
    history_bytes: usize,
    /// Pages kept parsed between tiles.
    open_pages: RefCell<OpenPages>,
    /// Bounded cache of live Vision OCR text results for scanned pages.
    ocr_cache: RefCell<HashMap<PageIndex, (OcrMode, PageText)>>,
    /// What the buttons of one version of the document say and do.
    buttons: RefCell<Option<(u64, Buttons)>>,
}

type Buttons = HashMap<(PageIndex, u32), control::ButtonInfo>;

// SAFETY: `PdfiumDocumentSession` is only accessed through methods that
// acquire `self.lib.api_lock` before invoking any PDFium C function.
unsafe impl Send for PdfiumDocumentSession {}

impl Drop for PdfiumDocumentSession {
    fn drop(&mut self) {
        let _guard = self.lib.api_lock.lock();
        self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
        if !self.form_handle.is_null() {
            unsafe { (self.lib.fns.FPDFDOC_ExitFormFillEnvironment)(self.form_handle) };
            self.form_handle = std::ptr::null_mut();
        }
        if !self.doc.is_null() {
            // SAFETY: `doc` is valid and closed exactly once while `backing` is still alive.
            unsafe { (self.lib.fns.FPDF_CloseDocument)(self.doc) };
            self.doc = std::ptr::null_mut();
        }
    }
}

impl PdfiumDocumentSession {
    pub fn open_file(
        lib: Arc<PdfiumLib>,
        path: &Path,
        password: Option<&str>,
    ) -> Result<Self, EngineError> {
        let file = File::open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                EngineError::NotFound(path.display().to_string())
            } else {
                EngineError::Io(e)
            }
        })?;
        let file_len = file.metadata()?.len();
        if file_len == 0 {
            return Err(EngineError::InvalidDocument("file is empty".to_string()));
        }

        // SAFETY: Read-only mapping of an immutable open file; kept alive in `backing`
        // until after `FPDF_CloseDocument` runs in `Drop` or `reload_from_backing`.
        let mmap = unsafe { Mmap::map(&file) }?;

        let c_password = password
            .map(CString::new)
            .transpose()
            .map_err(|_| EngineError::InvalidDocument("password contains NUL byte".to_string()))?;

        Self::from_backing(lib, PdfBacking::Mmap(mmap), c_password, path)
    }

    fn from_backing(
        lib: Arc<PdfiumLib>,
        backing: PdfBacking,
        password: Option<CString>,
        path: &Path,
    ) -> Result<Self, EngineError> {
        let (doc, metadata, page_sizes, outline) =
            load_doc_from_slice(&lib, backing.as_slice(), password.as_ref(), path)?;
        let mut form_info = Box::new(FPDF_FORMFILLINFO::new_v1());
        let form_handle = {
            let _guard = lib.api_lock.lock();
            unsafe { (lib.fns.FPDFDOC_InitFormFillEnvironment)(doc, &mut *form_info) }
        };

        Ok(Self {
            lib,
            doc,
            form_handle,
            form_info,
            backing,
            password,
            metadata,
            page_sizes,
            outline,
            current_rev: 0,
            next_rev: 0,
            clean_rev: Some(0),
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            history_bytes: 0,
            open_pages: RefCell::default(),
            ocr_cache: RefCell::default(),
            buttons: RefCell::default(),
        })
    }

    fn reload_from_backing(&mut self, new_backing: PdfBacking, path_hint: &Path) -> Result<(), EngineError> {
        let _guard = self.lib.api_lock.lock();
        let (new_doc, metadata, page_sizes, outline) =
            load_doc_from_slice_locked(&self.lib, new_backing.as_slice(), self.password.as_ref(), path_hint)?;
        self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
        let old_form = std::mem::replace(&mut self.form_handle, std::ptr::null_mut());
        if !old_form.is_null() {
            unsafe { (self.lib.fns.FPDFDOC_ExitFormFillEnvironment)(old_form) };
        }
        let old_doc = std::mem::replace(&mut self.doc, new_doc);
        if !old_doc.is_null() {
            unsafe { (self.lib.fns.FPDF_CloseDocument)(old_doc) };
        }
        self.form_handle = unsafe {
            (self.lib.fns.FPDFDOC_InitFormFillEnvironment)(self.doc, &mut *self.form_info)
        };
        self.backing = new_backing;
        self.metadata = metadata;
        self.page_sizes = page_sizes;
        self.outline = outline;
        self.ocr_cache.get_mut().clear();
        Ok(())
    }

    fn trim_history(&mut self) {
        while self.undo_stack.len() > MAX_UNDO_STEPS {
            if let Some(old) = self.undo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(old.bytes.len());
            }
        }
        while self.history_bytes > MAX_HISTORY_BYTES {
            if let Some(old) = self.undo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(old.bytes.len());
            } else if let Some(old) = self.redo_stack.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(old.bytes.len());
            } else {
                break;
            }
        }
    }

    /// Cut the text in `regions` out of the file and black the regions out.
    fn redact(&mut self, regions: &[RedactionRegion]) -> Result<(String, InvalidationScope), EngineError> {
        let by_page = security::regions_by_page(&self.page_sizes, regions);
        let count: usize = by_page.values().map(Vec::len).sum();
        let (original, areas) = {
            let _guard = self.lib.api_lock.lock();
            let areas = security::pdf_areas(&self.lib, self.doc, &self.page_sizes, &by_page)?;
            (edit::save_doc_to_bytes(&self.lib, self.doc)?, areas)
        };

        // Pages whose text cannot be cut exactly become pictures instead.
        let mut flatten = BTreeSet::new();
        let cut = loop {
            let result = {
                let _guard = self.lib.api_lock.lock();
                let widths = |name: &str| security::standard_font_widths(&self.lib, name);
                cut_text(&original, &areas, &flatten, self.page_sizes.len(), &widths, Purpose::Redact)
            };
            let Some((bytes, refused)) = result else {
                flatten = by_page.keys().copied().collect();
                break None;
            };
            flatten.extend(refused);
            let wrong = self.badly_cut_pages(&bytes, &by_page, &flatten)?;
            if wrong.is_empty() {
                break Some(bytes);
            }
            flatten.extend(wrong);
        };

        if let Some(bytes) = cut {
            self.reload_from_backing(PdfBacking::Owned(bytes), Path::new("redacted.pdf"))?;
        }
        if !flatten.is_empty() {
            let result = {
                let _guard = self.lib.api_lock.lock();
                self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
                security::flatten_pages(&self.lib, self.doc, &self.page_sizes, &by_page, &flatten)
            };
            if let Err(e) = result {
                self.reload_from_backing(PdfBacking::Owned(original), Path::new("redacted.pdf"))?;
                return Err(e);
            }
        }
        let scope = match by_page.keys().next() {
            Some(&page) if by_page.len() == 1 => InvalidationScope::SinglePage(page),
            _ => InvalidationScope::AllPages,
        };
        let plural = if count == 1 { "" } else { "s" };
        Ok((format!("Redact {count} Area{plural}"), scope))
    }

    fn password(&self) -> Option<&str> {
        self.password.as_ref().and_then(|p| p.to_str().ok())
    }

    /// Where the page of a control and the page it leads to are inside the PDF.
    fn frames(&self, pages: impl Iterator<Item = PageIndex>) -> Result<HashMap<PageIndex, PageFrame>, EngineError> {
        let mut frames = HashMap::new();
        for page in pages {
            let size = *self.page_sizes.get(page.as_usize()).ok_or(EngineError::PageOutOfRange(page.0))?;
            let handle = unsafe { (self.lib.fns.FPDF_LoadPage)(self.doc, page.0 as i32) };
            if handle.is_null() {
                return Err(EngineError::PageOutOfRange(page.0));
            }
            frames.insert(page, crate::signature::page_frame(&self.lib, handle, size));
            unsafe { (self.lib.fns.FPDF_ClosePage)(handle) };
        }
        Ok(frames)
    }

    /// Add, change or remove form fields, buttons and links, if that is what `cmd` is for.
    fn edit_controls(&mut self, cmd: &DocumentCommand) -> Option<Result<(String, InvalidationScope), EngineError>> {
        let result = match cmd {
            DocumentCommand::PutControls { page, controls, framed } => {
                let label = match controls.as_slice() {
                    [one] => format!("Add {}", one.kind.label()),
                    many => format!("Add {} Fields", many.len()),
                };
                self.write_controls(*page, controls, |bytes, password, pages| {
                    Ok((control::put(bytes, password, *page, controls, *framed, pages)?, None))
                })
                .map(|()| (label, InvalidationScope::SinglePage(*page)))
            }
            DocumentCommand::ChangeControl { page, annot_index, before, after } => {
                let what = if ControlKind::is_field(&after.kind) || before.rect == after.rect { "Change" } else { "Move" };
                self.write_controls(*page, std::slice::from_ref(after), |bytes, password, pages| {
                    let (bytes, held) =
                        control::change(bytes, password, (*page, *annot_index), (before, after), pages)?;
                    let (page, annot_index) = (*page, *annot_index);
                    let again = held.map(|held| match held {
                        control::Held::Text(value) => DocumentCommand::SetFormTextValue { page, annot_index, value },
                        control::Held::Option(i) => {
                            DocumentCommand::SelectFormOption { page, annot_index, option_index: i as i32 }
                        }
                    });
                    Ok((bytes, again))
                })
                .map(|()| (format!("{what} {}", after.kind.label()), InvalidationScope::SinglePage(*page)))
            }
            DocumentCommand::RemoveControl { page, annot_index } => self
                .write_controls(*page, &[], |bytes, password, _| {
                    Ok((control::remove(bytes, password, *page, *annot_index)?, None))
                })
                .map(|()| ("Delete Field".to_string(), InvalidationScope::SinglePage(*page))),
            DocumentCommand::ClearForm => self.clear_form(),
            _ => return None,
        };
        Some(result)
    }

    fn write_controls(
        &mut self,
        page: PageIndex,
        controls: &[Control],
        write: impl FnOnce(&[u8], Option<&str>, &control::Pages) -> Result<(Vec<u8>, Option<DocumentCommand>), EngineError>,
    ) -> Result<(), EngineError> {
        let (bytes, frames, bold) = {
            let _guard = self.lib.api_lock.lock();
            self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
            let leads_to = controls.iter().filter_map(|c| match c.kind.action() {
                Some(ControlAction::Page(to)) => Some(*to),
                _ => None,
            });
            let frames = self.frames(std::iter::once(page).chain(leads_to))?;
            let is_button = |c: &Control| matches!(c.kind, ControlKind::Button { .. });
            let bold = if controls.iter().any(is_button) {
                security::standard_font_widths(&self.lib, "Helvetica-Bold").unwrap_or_default()
            } else {
                Vec::new()
            };
            (edit::save_doc_to_bytes(&self.lib, self.doc)?, frames, bold)
        };
        let pages = control::Pages { frames: &frames, bold: &bold };
        let (changed, then) = write(&bytes, self.password(), &pages)?;
        self.reload_from_backing(PdfBacking::Owned(changed), Path::new("edited.pdf"))?;
        if let Some(cmd) = then {
            self.run_command(&cmd, Clearing::Delete)?;
        }
        Ok(())
    }

    fn clear_form(&mut self) -> Result<(String, InvalidationScope), EngineError> {
        let bytes = {
            let _guard = self.lib.api_lock.lock();
            self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
            edit::save_doc_to_bytes(&self.lib, self.doc)?
        };
        let (cleared, texts) = control::clear(&bytes, self.password())?;
        self.reload_from_backing(PdfBacking::Owned(cleared), Path::new("edited.pdf"))?;
        for (page, annot_index, value) in texts {
            self.run_command(&DocumentCommand::SetFormTextValue { page, annot_index, value }, Clearing::Delete)?;
        }
        Ok(("Clear Form".to_string(), InvalidationScope::AllPages))
    }

    /// Fill in what the buttons on a page say and do. That takes reading the whole file, so it is
    /// only done for pages with buttons, and kept.
    fn describe_buttons(&self, page: PageIndex, layout: &mut PageFormLayout) {
        const TOO_LARGE: usize = 100 * 1024 * 1024;
        let is_button = |c: &oxie_core::PlacedControl| matches!(c.control.kind, ControlKind::Button { .. });
        if !layout.controls.iter().any(is_button) || self.backing.as_slice().len() > TOO_LARGE {
            return;
        }
        let mut kept = self.buttons.borrow_mut();
        if kept.as_ref().is_none_or(|(rev, _)| *rev != self.current_rev) {
            let edited = if self.is_dirty() {
                let _guard = self.lib.api_lock.lock();
                edit::save_doc_to_bytes(&self.lib, self.doc).ok()
            } else {
                None
            };
            let bytes = edited.as_deref().unwrap_or(self.backing.as_slice());
            let found = control::buttons(bytes, self.password()).unwrap_or_default();
            *kept = Some((self.current_rev, found));
        }
        let Some((_, found)) = kept.as_ref() else { return };
        for placed in &mut layout.controls {
            if let ControlKind::Button { title, color, action } = &mut placed.control.kind
                && let Some(info) = found.get(&(page, placed.annot_index))
            {
                (*title, *color, *action) = (info.title.clone(), info.color, info.action.clone());
            }
        }
    }

    /// Run a command that takes something off a page, without letting the rest of it move.
    fn edit_page(
        &mut self,
        cmd: &DocumentCommand,
        page: PageIndex,
        area: PageRect,
        replaces_text: bool,
        snapshot: Option<&[u8]>,
    ) -> Result<(String, InvalidationScope), EngineError> {
        let size = *self.page_sizes.get(page.as_usize()).ok_or(EngineError::PageOutOfRange(page.0))?;
        let before = text::extract_page_text(&self.lib, self.doc, page, size)?;
        let original = {
            let _guard = self.lib.api_lock.lock();
            self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
            match snapshot {
                Some(bytes) => bytes.to_vec(),
                None => edit::save_doc_to_bytes(&self.lib, self.doc)?,
            }
        };
        if replaces_text {
            let (style, in_annotation) = {
                let _guard = self.lib.api_lock.lock();
                edit::text_to_replace(&self.lib, self.doc, &self.page_sizes, page, area)?
            };
            if !in_annotation && let Some(bytes) = self.without_text(&original, page, area)? {
                self.reload_from_backing(PdfBacking::Owned(bytes), Path::new("edited.pdf"))?;
                let result = self.run_command(cmd, Clearing::Done(style));
                if result.is_err() {
                    self.reload_from_backing(PdfBacking::Owned(original), Path::new("edited.pdf"))?;
                }
                return result;
            }
        }
        let result = self.run_command(cmd, Clearing::Delete)?;
        let after = text::extract_page_text(&self.lib, self.doc, page, size)?;
        if security::rest_unmoved(&before, &after, &[area]) {
            return Ok(result);
        }
        self.reload_from_backing(PdfBacking::Owned(original), Path::new("edited.pdf"))?;
        self.run_command(cmd, Clearing::Cover)
    }

    fn run_command(
        &mut self,
        cmd: &DocumentCommand,
        clearing: Clearing,
    ) -> Result<(String, InvalidationScope), EngineError> {
        let _guard = self.lib.api_lock.lock();
        self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
        edit::apply_command_to_doc(&self.lib, self.doc, self.form_handle, &mut self.page_sizes, cmd, clearing)
    }

    /// `original` with only the letters in `area` gone, if that can be done exactly.
    fn without_text(
        &self,
        original: &[u8],
        page: PageIndex,
        area: PageRect,
    ) -> Result<Option<Vec<u8>>, EngineError> {
        let by_page = BTreeMap::from([(page, vec![area])]);
        let none = BTreeSet::new();
        let cut = {
            let _guard = self.lib.api_lock.lock();
            let areas = security::pdf_areas(&self.lib, self.doc, &self.page_sizes, &by_page)?;
            let widths = |name: &str| security::standard_font_widths(&self.lib, name);
            cut_text(original, &areas, &none, self.page_sizes.len(), &widths, Purpose::Replace)
        };
        let Some((bytes, _)) = cut.filter(|(_, refused)| refused.is_empty()) else { return Ok(None) };
        Ok(self.badly_cut_pages(&bytes, &by_page, &none)?.is_empty().then_some(bytes))
    }

    /// Pages of `bytes`, other than `skip`, where a redaction left text behind or moved any.
    fn badly_cut_pages(
        &self,
        bytes: &[u8],
        by_page: &BTreeMap<PageIndex, Vec<PageRect>>,
        skip: &BTreeSet<PageIndex>,
    ) -> Result<Vec<PageIndex>, EngineError> {
        let (doc, _, sizes, _) = {
            let _guard = self.lib.api_lock.lock();
            load_doc_from_slice_locked(&self.lib, bytes, None, Path::new("redacted.pdf"))?
        };
        let mut wrong = Vec::new();
        for (&page, rects) in by_page.iter().filter(|(p, _)| !skip.contains(p)) {
            let size = self.page_sizes[page.as_usize()];
            let before = text::extract_page_text(&self.lib, self.doc, page, size);
            let after = text::extract_page_text(&self.lib, doc, page, size);
            let same = matches!((before, after), (Ok(b), Ok(a)) if security::only_removed(&b, &a, rects));
            if !same || sizes.get(page.as_usize()) != Some(&size) {
                wrong.push(page);
            }
        }
        let _guard = self.lib.api_lock.lock();
        unsafe { (self.lib.fns.FPDF_CloseDocument)(doc) };
        Ok(wrong)
    }

    /// Every page as it goes into a Word document.
    fn word_pages(&self, with_pictures: bool) -> Result<Vec<word::WordPage>, EngineError> {
        let copy = FlatCopy::new(&self.lib, self.doc, self.password.as_ref())?;
        let mut pages = Vec::with_capacity(self.page_sizes.len());
        for (i, size) in self.page_sizes.iter().enumerate() {
            let index = PageIndex::new(i as u32);
            let text = self.extract_page_text_with_options(index, true, OcrMode::Accurate)?;
            let recognized = text.from_ocr.then_some(text);
            pages.push(copy.read(self.doc, index, *size, &self.page_sizes, recognized, with_pictures)?);
        }
        Ok(pages)
    }

    fn embedded_text(&self, page: PageIndex) -> Result<PageText, EngineError> {
        let size = self.page_sizes.get(page.as_usize()).copied().ok_or(EngineError::PageOutOfRange(page.0))?;
        text::extract_page_text(&self.lib, self.doc, page, size)
    }

    fn apply_ocr_layer(
        &mut self,
        pages: &[PageIndex],
        mode: OcrMode,
        only_scanned: bool,
    ) -> Result<MutationSummary, EngineError> {
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for &p in pages {
            if p.as_usize() < self.page_sizes.len() && seen.insert(p) {
                targets.push(p);
            }
        }
        if targets.is_empty() {
            return Err(EngineError::Edit("No valid pages selected for OCR.".to_string()));
        }

        let mut recognized: Vec<(PageIndex, ocr::OcrPageResult)> = Vec::new();
        for page in targets {
            let size = self.page_sizes[page.as_usize()];
            let embedded_non_ws = if only_scanned {
                text::extract_page_text(&self.lib, self.doc, page, size)?
                    .chars
                    .iter()
                    .filter(|c| !c.ch.is_whitespace())
                    .count()
            } else {
                0
            };
            let Some((bgra, w, h)) = ocr::render_for_ocr(
                &self.lib,
                self.doc,
                page,
                size,
                mode,
                only_scanned,
                embedded_non_ws,
            )?
            else {
                continue;
            };
            let res = ocr::recognize_bgra(&bgra, w, h, size, mode)?;
            if !res.words.is_empty() {
                recognized.push((page, res));
            }
        }

        if recognized.is_empty() {
            return Err(EngineError::Edit(
                "No scanned pages needed OCR (text is already searchable or none was detected)."
                    .to_string(),
            ));
        }

        let pre_snapshot = if self.backing.as_slice().len() <= MAX_SINGLE_SNAPSHOT_BYTES {
            let _guard = self.lib.api_lock.lock();
            edit::save_doc_to_bytes(&self.lib, self.doc).ok()
        } else {
            None
        };

        let total_words = {
            let _guard = self.lib.api_lock.lock();
            self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
            edit::embed_ocr_text_layers(&self.lib, self.doc, &self.page_sizes, &recognized)?
        };
        if total_words == 0 {
            return Err(EngineError::Edit("Could not embed OCR text objects.".to_string()));
        }

        for (p, _) in &recognized {
            self.ocr_cache.get_mut().remove(p);
        }
        let invalidated = if recognized.len() == 1 {
            InvalidationScope::SinglePage(recognized[0].0)
        } else {
            InvalidationScope::AllPages
        };
        let label = format!(
            "Recognized text on {} page(s) ({total_words} words)",
            recognized.len()
        );
        if let Some(bytes) = pre_snapshot {
            for old in self.redo_stack.drain(..) {
                self.history_bytes = self.history_bytes.saturating_sub(old.bytes.len());
            }
            self.history_bytes += bytes.len();
            self.undo_stack.push_back(HistorySnapshot {
                label: label.clone(),
                rev: self.current_rev,
                bytes,
            });
            self.trim_history();
        }
        self.next_rev += 1;
        self.current_rev = self.next_rev;
        Ok(self.make_summary(label, invalidated))
    }

    fn make_summary(&self, label: String, invalidated: InvalidationScope) -> MutationSummary {
        MutationSummary {
            label,
            page_sizes: self.page_sizes.clone(),
            invalidated,
            dirty: self.is_dirty(),
            can_undo: !self.undo_stack.is_empty(),
            can_redo: !self.redo_stack.is_empty(),
            undo_label: self.undo_stack.back().map(|s| s.label.clone()),
            redo_label: self.redo_stack.back().map(|s| s.label.clone()),
        }
    }
}

fn load_doc_from_slice(
    lib: &PdfiumLib,
    bytes: &[u8],
    password: Option<&CString>,
    path_hint: &Path,
) -> Result<(FPDF_DOCUMENT, DocumentMetadata, Vec<PageSize>, Vec<OutlineItem>), EngineError> {
    let _guard = lib.api_lock.lock();
    load_doc_from_slice_locked(lib, bytes, password, path_hint)
}

fn load_doc_from_slice_locked(
    lib: &PdfiumLib,
    bytes: &[u8],
    password: Option<&CString>,
    path_hint: &Path,
) -> Result<(FPDF_DOCUMENT, DocumentMetadata, Vec<PageSize>, Vec<OutlineItem>), EngineError> {
    let password_ptr = password.map_or(std::ptr::null(), |s| s.as_ptr());
    let doc = unsafe {
        (lib.fns.FPDF_LoadMemDocument64)(bytes.as_ptr().cast(), bytes.len(), password_ptr)
    };
    if doc.is_null() {
        let err = unsafe { (lib.fns.FPDF_GetLastError)() };
        return Err(map_pdfium_error(err, path_hint));
    }

    let count_i32 = unsafe { (lib.fns.FPDF_GetPageCount)(doc) };
    if count_i32 < 0 {
        unsafe { (lib.fns.FPDF_CloseDocument)(doc) };
        return Err(EngineError::InvalidDocument("negative page count".to_string()));
    }
    let page_count = count_i32 as u32;

    let mut page_sizes = Vec::with_capacity(page_count as usize);
    for i in 0..count_i32 {
        let mut sz = FS_SIZEF {
            width: 612.0,
            height: 792.0,
        };
        let ok = unsafe { (lib.fns.FPDF_GetPageSizeByIndexF)(doc, i, &mut sz) };
        if ok != 0 && sz.width > 0.0 && sz.height > 0.0 {
            page_sizes.push(PageSize::new(sz.width, sz.height));
        } else {
            page_sizes.push(PageSize::new(612.0, 792.0));
        }
    }

    let metadata = DocumentMetadata {
        title: read_meta(lib, doc, "Title"),
        author: read_meta(lib, doc, "Author"),
        subject: read_meta(lib, doc, "Subject"),
        creator: read_meta(lib, doc, "Creator"),
        producer: read_meta(lib, doc, "Producer"),
        page_count,
        page_labels: read_page_labels(lib, doc, page_count),
    };

    let mut visited = HashSet::new();
    let outline = read_outline_level(lib, doc, std::ptr::null_mut(), &mut visited, 0);

    Ok((doc, metadata, page_sizes, outline))
}

impl PdfDocumentSession for PdfiumDocumentSession {
    fn metadata(&self) -> &DocumentMetadata {
        &self.metadata
    }

    fn page_count(&self) -> u32 {
        self.metadata.page_count
    }

    fn page_sizes(&self) -> &[PageSize] {
        &self.page_sizes
    }

    fn outline(&self) -> &[OutlineItem] {
        &self.outline
    }

    fn render_tile(
        &self,
        req: &TileRenderRequest,
        buf: &mut [u8],
        cancel: &dyn Fn() -> bool,
    ) -> Result<RenderOutcome, EngineError> {
        let size = self
            .page_sizes
            .get(req.page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(req.page.0))?;
        render::render_tile(&mut self.open_pages.borrow_mut(), &self.lib, self.doc, self.form_handle, size, req, buf, cancel)
    }

    fn render_overview(
        &self,
        page: PageIndex,
        target_width_px: u32,
        rotation: PageRotation,
        buf: &mut Vec<u8>,
    ) -> Result<PixelSize, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        render::render_overview(
            &mut self.open_pages.borrow_mut(),
            &self.lib,
            self.doc,
            self.form_handle,
            page,
            size,
            target_width_px,
            rotation,
            buf,
        )
    }

    fn extract_page_text(&self, page: PageIndex) -> Result<PageText, EngineError> {
        self.extract_page_text_with_options(page, true, OcrMode::Accurate)
    }

    fn extract_page_text_with_options(
        &self,
        page: PageIndex,
        allow_ocr: bool,
        ocr_mode: OcrMode,
    ) -> Result<PageText, EngineError> {
        if !allow_ocr {
            return self.embedded_text(page);
        }
        match self.begin_page_text(page, ocr_mode)? {
            PageReading::Text(text) => Ok(text),
            PageReading::Picture(recognize) => {
                let text = recognize()?;
                self.keep_page_text(page, ocr_mode, &text);
                Ok(text)
            }
        }
    }

    fn begin_page_text(&self, page: PageIndex, mode: OcrMode) -> Result<PageReading, EngineError> {
        let embedded = self.embedded_text(page)?;
        let letters = |text: &PageText| text.chars.iter().filter(|c| !c.ch.is_whitespace()).count();
        let embedded_non_ws = letters(&embedded);
        if embedded_non_ws >= ocr::DIGITAL_TEXT_THRESHOLD {
            return Ok(PageReading::Text(embedded));
        }
        if let Some((cached_mode, cached_text)) = self.ocr_cache.borrow().get(&page)
            && *cached_mode >= mode
        {
            return Ok(PageReading::Text(cached_text.clone()));
        }
        let size = self.page_sizes[page.as_usize()];
        let picture = ocr::render_for_ocr(&self.lib, self.doc, page, size, mode, true, embedded_non_ws)?;
        let Some((bgra, w, h)) = picture else {
            return Ok(PageReading::Text(embedded));
        };
        Ok(PageReading::Picture(Box::new(move || {
            let recognized = ocr::recognize_bgra(&bgra, w, h, size, mode)?.page_text;
            Ok(if letters(&recognized) > embedded_non_ws { recognized } else { embedded })
        })))
    }

    fn keep_page_text(&self, page: PageIndex, mode: OcrMode, text: &PageText) {
        if !text.from_ocr {
            return;
        }
        let mut cache = self.ocr_cache.borrow_mut();
        if cache.len() >= MAX_OCR_CACHE_PAGES
            && let Some(&evict_key) = cache.keys().next()
        {
            cache.remove(&evict_key);
        }
        cache.insert(page, (mode, text.clone()));
    }

    fn extract_page_links(&self, page: PageIndex) -> Result<Vec<PageLink>, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        text::extract_page_links(&self.lib, self.doc, page, size, &self.page_sizes)
    }

    fn extract_page_markups(&self, page: PageIndex) -> Result<Vec<PageMarkup>, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        markup::extract_page_markups(&self.lib, self.doc, page, size)
    }

    fn extract_paragraphs(&self, page: PageIndex, text: Option<&PageText>) -> Result<Vec<word::PageParagraph>, EngineError> {
        let size = self.page_sizes.get(page.as_usize()).copied().ok_or(EngineError::PageOutOfRange(page.0))?;
        Ok(word::paragraphs_on(crate::word::read_page(&self.lib, self.doc, page, size, text)))
    }

    fn extract_page_form_layout(
        &self,
        page: PageIndex,
        page_text: Option<&PageText>,
    ) -> Result<PageFormLayout, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        let mut layout =
            form::extract_page_form_layout(&self.lib, self.doc, self.form_handle, page, size, page_text)?;
        self.describe_buttons(page, &mut layout);
        layout.tables = word::tables_on(crate::word::read_page(&self.lib, self.doc, page, size, page_text));
        Ok(layout)
    }

    fn release_caches(&self) {
        let _guard = self.lib.api_lock.lock();
        self.open_pages.borrow_mut().close_all(&self.lib, self.form_handle);
        self.ocr_cache.borrow_mut().clear();
    }

    fn apply_command(&mut self, cmd: &DocumentCommand) -> Result<MutationSummary, EngineError> {
        if let DocumentCommand::ApplyOcrLayer {
            pages,
            mode,
            only_scanned,
        } = cmd
        {
            return self.apply_ocr_layer(pages, *mode, *only_scanned);
        }

        let undone_with_previous = matches!(
            cmd,
            DocumentCommand::PlaceSignature { lifted: true, .. } | DocumentCommand::PutShape { lifted: true, .. }
        );
        let pre_snapshot = if !undone_with_previous && self.backing.as_slice().len() <= MAX_SINGLE_SNAPSHOT_BYTES {
            let _guard = self.lib.api_lock.lock();
            edit::save_doc_to_bytes(&self.lib, self.doc).ok()
        } else {
            None
        };

        let (label, invalidated) = if let DocumentCommand::RedactRegions { regions } = cmd {
            self.redact(regions)?
        } else if let DocumentCommand::ReplaceWith { path, saved } = cmd {
            self.reload_from_backing(PdfBacking::Owned(std::fs::read(path)?), path)?;
            let label = if *saved { "Revert to Saved" } else { "Restore Unsaved Edits" };
            (label.to_string(), InvalidationScope::AllPages)
        } else if let Some(result) = self.edit_controls(cmd) {
            result?
        } else if let Some((page, area, replaces_text)) = cleared_area(cmd) {
            self.edit_page(cmd, page, area, replaces_text, pre_snapshot.as_deref())?
        } else {
            self.run_command(cmd, Clearing::Delete)?
        };
        self.metadata.page_count = self.page_sizes.len() as u32;
        match invalidated {
            InvalidationScope::SinglePage(p) => {
                self.ocr_cache.get_mut().remove(&p);
            }
            InvalidationScope::AllPages => {
                self.ocr_cache.get_mut().clear();
            }
        }

        if let Some(bytes) = pre_snapshot {
            for old in self.redo_stack.drain(..) {
                self.history_bytes = self.history_bytes.saturating_sub(old.bytes.len());
            }
            self.history_bytes += bytes.len();
            self.undo_stack.push_back(HistorySnapshot {
                label: label.clone(),
                rev: self.current_rev,
                bytes,
            });
            self.trim_history();
        }
        self.next_rev += 1;
        self.current_rev = self.next_rev;
        if matches!(cmd, DocumentCommand::ReplaceWith { saved: true, .. }) {
            self.clean_rev = Some(self.current_rev);
        }
        Ok(self.make_summary(label, invalidated))
    }

    fn undo(&mut self) -> Result<Option<MutationSummary>, EngineError> {
        let Some(target) = self.undo_stack.pop_back() else {
            return Ok(None);
        };
        self.history_bytes = self.history_bytes.saturating_sub(target.bytes.len());

        let cur_bytes = {
            let _guard = self.lib.api_lock.lock();
            edit::save_doc_to_bytes(&self.lib, self.doc)?
        };
        let label = target.label.clone();
        let target_rev = target.rev;
        self.reload_from_backing(PdfBacking::Owned(target.bytes), Path::new("undo.pdf"))?;
        self.history_bytes += cur_bytes.len();
        self.redo_stack.push_back(HistorySnapshot {
            label: label.clone(),
            rev: self.current_rev,
            bytes: cur_bytes,
        });
        self.current_rev = target_rev;
        self.trim_history();
        Ok(Some(self.make_summary(
            format!("Undo {label}"),
            InvalidationScope::AllPages,
        )))
    }

    fn redo(&mut self) -> Result<Option<MutationSummary>, EngineError> {
        let Some(target) = self.redo_stack.pop_back() else {
            return Ok(None);
        };
        self.history_bytes = self.history_bytes.saturating_sub(target.bytes.len());

        let cur_bytes = {
            let _guard = self.lib.api_lock.lock();
            edit::save_doc_to_bytes(&self.lib, self.doc)?
        };
        let label = target.label.clone();
        let target_rev = target.rev;
        self.reload_from_backing(PdfBacking::Owned(target.bytes), Path::new("redo.pdf"))?;
        self.history_bytes += cur_bytes.len();
        self.undo_stack.push_back(HistorySnapshot {
            label: label.clone(),
            rev: self.current_rev,
            bytes: cur_bytes,
        });
        self.current_rev = target_rev;
        self.trim_history();
        Ok(Some(self.make_summary(
            format!("Redo {label}"),
            InvalidationScope::AllPages,
        )))
    }

    fn begin_export(&self, mode: &SaveMode) -> Result<Option<Export>, EngineError> {
        let (SaveMode::ExportDocx { dest_path, .. } | SaveMode::ExportPlainText { dest_path }) = mode else {
            return Ok(None);
        };
        // Long documents take a while, so a copy is exported and this one can still be read.
        let bytes = {
            let _guard = self.lib.api_lock.lock();
            edit::save_doc_to_bytes(&self.lib, self.doc)?
        };
        let mut copy =
            Self::from_backing(self.lib.clone(), PdfBacking::Owned(bytes), self.password.clone(), dest_path)?;
        let mode = mode.clone();
        Ok(Some(Box::new(move || copy.save_pdf(&mode))))
    }

    fn save_pdf(&mut self, mode: &SaveMode) -> Result<SaveOutcome, EngineError> {
        match mode {
            SaveMode::SaveInPlace { path } => {
                let bytes = {
                    let _guard = self.lib.api_lock.lock();
                    edit::save_doc_to_bytes(&self.lib, self.doc)?
                };
                edit::atomic_write_pdf(&bytes, path)?;
                let file = File::open(path)?;
                // SAFETY: File was just written and atomically renamed into place.
                let mmap = unsafe { Mmap::map(&file) }?;
                self.reload_from_backing(PdfBacking::Mmap(mmap), path)?;
                self.clean_rev = Some(self.current_rev);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "PDF".to_string());
                Ok(SaveOutcome {
                    path: path.clone(),
                    cleared_dirty: true,
                    reveal_in_finder: false,
                    message: format!("Saved {name}"),
                })
            }
            SaveMode::WorkingCopy { path } => {
                let bytes = {
                    let _guard = self.lib.api_lock.lock();
                    edit::save_doc_to_bytes(&self.lib, self.doc)?
                };
                edit::write_working_copy(&bytes, path)?;
                Ok(SaveOutcome {
                    path: path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: false,
                    message: String::new(),
                })
            }
            SaveMode::ExtractPages { pages, dest_path } => {
                {
                    let _guard = self.lib.api_lock.lock();
                    edit::extract_pages_to_pdf(&self.lib, self.doc, pages, dest_path)?;
                }
                let name = dest_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "PDF".to_string());
                Ok(SaveOutcome {
                    path: dest_path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Extracted {} page(s) to {name}", pages.len()),
                })
            }
            SaveMode::SplitIntoFiles {
                groups,
                dest_dir,
                base_name,
            } => {
                let written = {
                    let _guard = self.lib.api_lock.lock();
                    edit::split_doc_into_files(&self.lib, self.doc, groups, dest_dir, base_name)?
                };
                Ok(SaveOutcome {
                    path: dest_dir.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Split into {} PDF file(s)", written.len()),
                })
            }
            SaveMode::ExportDocx { dest_path, title } => {
                let pages = self.word_pages(true)?;
                let docx_bytes = word::build_word(title, self.metadata.author.as_deref(), pages, &self.outline);
                edit::atomic_write_bytes(&docx_bytes, dest_path)?;
                let name = dest_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Document.docx".to_string());
                Ok(SaveOutcome {
                    path: dest_path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Converted to Word: {name}"),
                })
            }
            SaveMode::ExportPlainText { dest_path } => {
                let content = word::build_plain_text(self.word_pages(false)?);
                edit::atomic_write_bytes(content.as_bytes(), dest_path)?;
                let name = dest_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Document.txt".to_string());
                Ok(SaveOutcome {
                    path: dest_path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Exported text: {name}"),
                })
            }
            SaveMode::ScrubMetadata { dest_path, options } => {
                let raw_bytes = {
                    let _guard = self.lib.api_lock.lock();
                    edit::save_doc_to_bytes(&self.lib, self.doc)?
                };
                let (clean_bytes, report) = crate::security::scrub_pdf_bytes(&raw_bytes, options)?;
                edit::atomic_write_bytes(&clean_bytes, dest_path)?;
                let total_removed = report.removed_info_entries
                    + report.removed_xmp_streams
                    + report.removed_annotations
                    + report.removed_js_entries;
                let name = dest_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Document.pdf".to_string());
                Ok(SaveOutcome {
                    path: dest_path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Scrubbed {total_removed} item(s) to {name}"),
                })
            }
            SaveMode::EncryptPdf { dest_path, options } => {
                let raw_bytes = {
                    let _guard = self.lib.api_lock.lock();
                    edit::save_doc_to_bytes(&self.lib, self.doc)?
                };
                let enc_bytes = crate::security::encrypt_pdf_bytes(&raw_bytes, options)?;
                edit::atomic_write_bytes(&enc_bytes, dest_path)?;
                let name = dest_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Protected.pdf".to_string());
                Ok(SaveOutcome {
                    path: dest_path.clone(),
                    cleared_dirty: false,
                    reveal_in_finder: true,
                    message: format!("Protected with AES-256: {name}"),
                })
            }
        }
    }

    fn is_dirty(&self) -> bool {
        self.clean_rev != Some(self.current_rev)
    }
}

fn map_pdfium_error(code: std::ffi::c_ulong, path: &Path) -> EngineError {
    match code {
        FPDF_ERR_FILE => EngineError::NotFound(path.display().to_string()),
        FPDF_ERR_FORMAT => EngineError::InvalidDocument("malformed PDF structure".to_string()),
        FPDF_ERR_PASSWORD => EngineError::PasswordRequired,
        FPDF_ERR_SECURITY => EngineError::UnsupportedSecurity,
        other => EngineError::InvalidDocument(format!("PDFium error code {other}")),
    }
}

fn read_meta(lib: &PdfiumLib, doc: FPDF_DOCUMENT, tag: &str) -> Option<String> {
    let c_tag = CString::new(tag).ok()?;
    let len = unsafe { (lib.fns.FPDF_GetMetaText)(doc, c_tag.as_ptr(), std::ptr::null_mut(), 0) };
    if len <= 2 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let written = unsafe {
        (lib.fns.FPDF_GetMetaText)(doc, c_tag.as_ptr(), buf.as_mut_ptr().cast(), len)
    };
    if written <= 2 {
        return None;
    }
    let s = decode_utf16le_nul(&buf[..written as usize]);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Without labels for its first page a PDF has none at all.
fn read_page_labels(lib: &PdfiumLib, doc: FPDF_DOCUMENT, page_count: u32) -> Vec<String> {
    let label = |page: u32| {
        let len = unsafe { (lib.fns.FPDF_GetPageLabel)(doc, page as i32, std::ptr::null_mut(), 0) };
        let mut buf = vec![0u8; len as usize];
        if len > 2 {
            unsafe { (lib.fns.FPDF_GetPageLabel)(doc, page as i32, buf.as_mut_ptr().cast(), len) };
        }
        decode_utf16le_nul(&buf)
    };
    if page_count == 0 || label(0).is_empty() { Vec::new() } else { (0..page_count).map(label).collect() }
}

fn read_outline_level(
    lib: &PdfiumLib,
    doc: FPDF_DOCUMENT,
    parent: FPDF_BOOKMARK,
    visited: &mut HashSet<usize>,
    depth: u32,
) -> Vec<OutlineItem> {
    const MAX_DEPTH: u32 = 32;
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut bm = unsafe { (lib.fns.FPDFBookmark_GetFirstChild)(doc, parent) };
    while !bm.is_null() {
        if !visited.insert(bm as usize) {
            break;
        }
        let title = read_bookmark_title(lib, bm);
        let target_page = read_bookmark_page(lib, doc, bm);
        let children = read_outline_level(lib, doc, bm, visited, depth + 1);
        items.push(OutlineItem {
            title,
            target_page,
            children,
        });
        bm = unsafe { (lib.fns.FPDFBookmark_GetNextSibling)(doc, bm) };
    }
    items
}

fn read_bookmark_title(lib: &PdfiumLib, bm: FPDF_BOOKMARK) -> String {
    let len = unsafe { (lib.fns.FPDFBookmark_GetTitle)(bm, std::ptr::null_mut(), 0) };
    if len <= 2 {
        return String::new();
    }
    let mut buf = vec![0u8; len as usize];
    let written =
        unsafe { (lib.fns.FPDFBookmark_GetTitle)(bm, buf.as_mut_ptr().cast(), len) };
    if written <= 2 {
        return String::new();
    }
    decode_utf16le_nul(&buf[..written as usize])
}

fn read_bookmark_page(lib: &PdfiumLib, doc: FPDF_DOCUMENT, bm: FPDF_BOOKMARK) -> Option<PageIndex> {
    let dest = unsafe { (lib.fns.FPDFBookmark_GetDest)(doc, bm) };
    if !dest.is_null() {
        let idx = unsafe { (lib.fns.FPDFDest_GetDestPageIndex)(doc, dest) };
        if idx >= 0 {
            return Some(PageIndex::new(idx as u32));
        }
    }
    let action = unsafe { (lib.fns.FPDFBookmark_GetAction)(bm) };
    if !action.is_null() {
        let kind = unsafe { (lib.fns.FPDFAction_GetType)(action) };
        if kind == PDFACTION_GOTO {
            let dest = unsafe { (lib.fns.FPDFAction_GetDest)(doc, action) };
            if !dest.is_null() {
                let idx = unsafe { (lib.fns.FPDFDest_GetDestPageIndex)(doc, dest) };
                if idx >= 0 {
                    return Some(PageIndex::new(idx as u32));
                }
            }
        }
    }
    None
}

/// The part of a page a command clears, and whether it does so to put new text there.
fn cleared_area(cmd: &DocumentCommand) -> Option<(PageIndex, PageRect, bool)> {
    match cmd {
        DocumentCommand::EditCellText { page, rect, clear_existing: true, clear_rect, .. } => {
            Some((*page, clear_rect.unwrap_or(*rect), true))
        }
        DocumentCommand::EditCombText { page, cell_rects, clear_existing: true, .. } => {
            let area = cell_rects.iter().copied().reduce(PageRect::union)?;
            Some((*page, area, true))
        }
        DocumentCommand::StampCheckmark { page, rect, .. } | DocumentCommand::ClearCheckmark { page, rect } => {
            Some((*page, *rect, false))
        }
        DocumentCommand::RemoveAnnotationAt { page, point } => {
            Some((*page, PageRect::new(point.x, point.y, 0.0, 0.0), false))
        }
        _ => None,
    }
}
