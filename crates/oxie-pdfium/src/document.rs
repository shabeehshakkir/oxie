use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::ffi::CString;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;
use oxie_core::{
    DocumentCommand, DocumentMetadata, EngineError, InvalidationScope, MutationSummary,
    OutlineItem, PageFormLayout, PageIndex, PageLink, PageMarkup, PageRotation, PageSize, PageText,
    PdfDocumentSession, PixelSize, RenderOutcome, SaveMode, SaveOutcome, TileRenderRequest,
};

use crate::bindings::{
    FPDF_BOOKMARK, FPDF_DOCUMENT, FPDF_ERR_FILE, FPDF_ERR_FORMAT, FPDF_ERR_PASSWORD,
    FPDF_ERR_SECURITY, FPDF_FORMFILLINFO, FPDF_FORMHANDLE, FS_SIZEF, PDFACTION_GOTO, PdfiumLib,
    decode_utf16le_nul,
};
use crate::render::OpenPages;
use crate::{edit, form, markup, render, text};

const MAX_UNDO_STEPS: usize = 20;
const MAX_HISTORY_BYTES: usize = 64 * 1024 * 1024;
const MAX_SINGLE_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;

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
}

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

        let backing = PdfBacking::Mmap(mmap);
        let (doc, metadata, page_sizes, outline) =
            load_doc_from_slice(&lib, backing.as_slice(), c_password.as_ref(), path)?;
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
            password: c_password,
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
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        text::extract_page_text(&self.lib, self.doc, page, size)
    }

    fn extract_page_links(&self, page: PageIndex) -> Result<Vec<PageLink>, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        text::extract_page_links(&self.lib, self.doc, page, size)
    }

    fn extract_page_markups(&self, page: PageIndex) -> Result<Vec<PageMarkup>, EngineError> {
        let size = self
            .page_sizes
            .get(page.as_usize())
            .copied()
            .ok_or(EngineError::PageOutOfRange(page.0))?;
        markup::extract_page_markups(&self.lib, self.doc, page, size)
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
        form::extract_page_form_layout(&self.lib, self.doc, self.form_handle, page, size, page_text)
    }

    fn release_caches(&self) {
        let _guard = self.lib.api_lock.lock();
        self.open_pages.borrow_mut().close_all(&self.lib, self.form_handle);
    }

    fn apply_command(&mut self, cmd: &DocumentCommand) -> Result<MutationSummary, EngineError> {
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

        let (label, invalidated) = {
            let _guard = self.lib.api_lock.lock();
            self.open_pages.get_mut().close_all(&self.lib, self.form_handle);
            edit::apply_command_to_doc(
                &self.lib,
                self.doc,
                self.form_handle,
                &mut self.page_sizes,
                cmd,
            )?
        };
        self.metadata.page_count = self.page_sizes.len() as u32;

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
                    message: format!("Saved {name}"),
                })
            }
            SaveMode::SaveAs { path } => {
                let bytes = {
                    let _guard = self.lib.api_lock.lock();
                    edit::save_doc_to_bytes(&self.lib, self.doc)?
                };
                edit::atomic_write_pdf(&bytes, path)?;
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "PDF".to_string());
                Ok(SaveOutcome {
                    path: path.clone(),
                    cleared_dirty: false,
                    message: format!("Saved copy to {name}"),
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
                    message: format!("Extracted {} page(s) to {name}", pages.len()),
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
