use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::annotations::{NoteKind, PageMarkup};
use crate::control::Control;
use crate::crop::{AutoCropMode, PageMargins};
use crate::redact::{EncryptOptions, RedactionRegion, ScrubOptions};
use crate::document::{
    DocumentMetadata, OutlineItem, PageIndex, PageLink, PageRotation, PageSize, PageText,
};
use crate::form::{CheckStyle, PageFormLayout};
use crate::geometry::{PagePoint, PageRect, PixelSize};
use crate::signature::SignatureArt;
use crate::shape::Shape;
use crate::word::PageParagraph;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("file not found: {0}")]
    NotFound(String),
    #[error("invalid or corrupted PDF document: {0}")]
    InvalidDocument(String),
    #[error("password required or incorrect")]
    PasswordRequired,
    #[error("unsupported security scheme")]
    UnsupportedSecurity,
    #[error("page index out of range: {0}")]
    PageOutOfRange(u32),
    #[error("PDF engine library error: {0}")]
    Library(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("render failed: {0}")]
    Render(String),
    #[error("{0}")]
    Edit(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileRenderRequest {
    pub page: PageIndex,
    /// Scale factor in device pixels per PDF point (zoom * backing_scale).
    pub scale_px_per_pt: f32,
    /// Page-space clip rectangle (top-down, 72 DPI) corresponding to this tile.
    pub page_clip_pt: PageRect,
    /// Target bitmap dimensions in pixels.
    pub pixel_size: PixelSize,
    /// Top-left pixel offset of this tile in the full scaled rotated page image.
    pub tile_origin_px: (f32, f32),
    /// Clockwise view rotation in 90-degree increments.
    pub rotation: PageRotation,
}

/// Text markup annotation subtype written directly into the PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkupKind {
    Highlight,
    Underline,
    Strikeout,
}

impl MarkupKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Highlight => "Highlight",
            Self::Underline => "Underline",
            Self::Strikeout => "Strikeout",
        }
    }
}

/// What it takes to get the text of a page.
pub enum PageReading {
    Text(PageText),
    /// The page is a picture. Recognizing its text is slow and needs nothing from the document, so
    /// it can be done on another thread.
    Picture(Box<dyn FnOnce() -> Result<PageText, EngineError> + Send>),
}

/// Work that needs nothing from the open document any more, so another thread can do it.
pub type Export = Box<dyn FnOnce() -> Result<SaveOutcome, EngineError> + Send>;

/// Recognition quality preset for hardware-accelerated OCR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OcrMode {
    Fast,
    Accurate,
}

/// Scope of cache/UI invalidation after a document mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidationScope {
    SinglePage(PageIndex),
    AllPages,
}

/// Summary returned to the UI after an edit, undo, or redo completes on the worker thread.
#[derive(Debug, Clone)]
pub struct MutationSummary {
    pub label: String,
    pub page_sizes: Vec<PageSize>,
    pub invalidated: InvalidationScope,
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
}

/// Raw BGRA8 bitmap payload for inserting an image as a PDF page.
#[derive(Debug, Clone)]
pub struct ImagePageData {
    pub width_px: u32,
    pub height_px: u32,
    pub bgra: Vec<u8>,
}

/// Target mode for saving or exporting pages from the active PDF session.
#[derive(Debug, Clone)]
pub enum SaveMode {
    /// Write the document to `path`, which is its file from then on.
    SaveInPlace {
        path: PathBuf,
    },
    /// Write the document as it is now to a file that only this user can read, for Oxie's own use.
    WorkingCopy {
        path: PathBuf,
    },
    ExtractPages {
        pages: Vec<PageIndex>,
        dest_path: PathBuf,
    },
    SplitIntoFiles {
        groups: Vec<Vec<PageIndex>>,
        dest_dir: PathBuf,
        base_name: String,
    },
    ExportDocx {
        dest_path: PathBuf,
        title: String,
    },
    ExportPlainText {
        dest_path: PathBuf,
    },
    ScrubMetadata {
        dest_path: PathBuf,
        options: ScrubOptions,
    },
    EncryptPdf {
        dest_path: PathBuf,
        options: EncryptOptions,
    },
}

/// Result returned after a save or page-extract operation completes.
#[derive(Debug, Clone)]
pub struct SaveOutcome {
    pub path: PathBuf,
    pub cleared_dirty: bool,
    pub reveal_in_finder: bool,
    pub message: String,
}

/// Reversible document edit commands executed by the single-owner worker thread.
#[derive(Debug, Clone)]
pub enum DocumentCommand {
    /// Take everything from the file at `path`. `saved` says that this is the document's own file.
    ReplaceWith {
        path: PathBuf,
        saved: bool,
    },
    AddMarkup {
        page: PageIndex,
        kind: MarkupKind,
        style: crate::mark::MarkStyle,
        rects: Vec<PageRect>,
        color: [u8; 4],
        note: String,
    },
    AddStickyNote {
        page: PageIndex,
        point: PagePoint,
        color: [u8; 4],
        note: String,
    },
    AddInk {
        page: PageIndex,
        strokes: Vec<Vec<PagePoint>>,
        color: [u8; 4],
        stroke_width_pt: f32,
    },
    PutShape {
        page: PageIndex,
        shape: Shape,
        /// Puts back one just picked up with `LiftShape`: undone together with it.
        lifted: bool,
    },
    /// Take a shape off the page to change it, or for good.
    LiftShape {
        page: PageIndex,
        bounds: PageRect,
    },
    AddText {
        page: PageIndex,
        point: PagePoint,
        text: String,
        font_size_pt: f32,
        color: [u8; 4],
    },
    UpdateMarkup {
        page: PageIndex,
        kind: NoteKind,
        bounds: PageRect,
        color: Option<[u8; 4]>,
        note: String,
    },
    RemoveMarkup {
        page: PageIndex,
        kind: NoteKind,
        bounds: PageRect,
    },
    PlaceSignature {
        page: PageIndex,
        /// Its box when straight.
        rect: PageRect,
        /// Clockwise about the middle of `rect`.
        degrees: f32,
        color: [u8; 3],
        art: Arc<SignatureArt>,
        /// Puts back one just picked up with `LiftSignature`: undone together with it.
        lifted: bool,
    },
    /// Take a signature off the page to move or resize it.
    LiftSignature {
        page: PageIndex,
        rect: PageRect,
    },
    RemoveAnnotationAt {
        page: PageIndex,
        point: PagePoint,
    },
    RotatePage {
        page: PageIndex,
        quarter_turns_cw: i8,
    },
    InsertBlankPage {
        at_index: u32,
        size: PageSize,
    },
    InsertBlankPages {
        at_index: u32,
        count: u32,
        size: PageSize,
    },
    DeletePage {
        page: PageIndex,
    },
    MovePage {
        from: PageIndex,
        to: PageIndex,
    },
    InsertPdfPages {
        source_path: PathBuf,
        at_index: u32,
    },
    InsertPdfPagesRange {
        source_path: PathBuf,
        page_indices: Option<Vec<u32>>,
        at_index: u32,
    },
    InsertMultiplePdfs {
        source_paths: Vec<PathBuf>,
        at_index: u32,
    },
    InsertImagePages {
        images: Vec<ImagePageData>,
        at_index: u32,
    },
    ToggleFormCheckbox {
        page: PageIndex,
        annot_index: u32,
    },
    SetFormTextValue {
        page: PageIndex,
        annot_index: u32,
        value: String,
    },
    SelectFormOption {
        page: PageIndex,
        annot_index: u32,
        option_index: i32,
    },
    StampCheckmark {
        page: PageIndex,
        rect: PageRect,
        style: CheckStyle,
        color: [u8; 4],
    },
    ClearCheckmark {
        page: PageIndex,
        rect: PageRect,
    },
    EditCellText {
        page: PageIndex,
        rect: PageRect,
        new_text: String,
        font_size_pt: f32,
        color: [u8; 4],
        clear_existing: bool,
        /// Where the replaced text sits, when that is not `rect`.
        clear_rect: Option<PageRect>,
    },
    EditCombText {
        page: PageIndex,
        cell_rects: Vec<PageRect>,
        new_text: String,
        font_size_pt: f32,
        color: [u8; 4],
        clear_existing: bool,
    },
    ApplyOcrLayer {
        pages: Vec<PageIndex>,
        mode: OcrMode,
        only_scanned: bool,
    },
    MovePages {
        pages: Vec<PageIndex>,
        drop_slot: u32,
    },
    RotatePages {
        pages: Vec<PageIndex>,
        quarter_turns_cw: i8,
    },
    DeletePages {
        pages: Vec<PageIndex>,
    },
    DuplicatePages {
        pages: Vec<PageIndex>,
    },
    AutoCropPages {
        pages: Vec<PageIndex>,
        mode: AutoCropMode,
        padding_pt: f32,
    },
    CropPagesMargins {
        pages: Vec<PageIndex>,
        margins: PageMargins,
    },
    ResetCropPages {
        pages: Vec<PageIndex>,
    },
    RedactRegions {
        regions: Vec<RedactionRegion>,
    },
    /// Put form fields, buttons or links on a page.
    PutControls {
        page: PageIndex,
        controls: Vec<Control>,
        /// Draw their boxes. Blanks on the page have their own.
        framed: bool,
    },
    ChangeControl {
        page: PageIndex,
        annot_index: u32,
        /// As it was read. Only what differs is written.
        before: Control,
        after: Control,
    },
    RemoveControl {
        page: PageIndex,
        annot_index: u32,
    },
    /// Empty every field in the document.
    ClearForm,
}

/// Abstract PDF engine factory.
pub trait PdfEngine: Send + Sync {
    fn open_file(
        &self,
        path: &Path,
        password: Option<&str>,
    ) -> Result<Box<dyn PdfDocumentSession>, EngineError>;
}

/// Single open document session. Implementations are not required to be `Sync`
/// so non-thread-safe engines (like PDFium) stay owned by one dedicated worker thread.
pub trait PdfDocumentSession: Send {
    fn metadata(&self) -> &DocumentMetadata;
    fn page_count(&self) -> u32;
    fn page_sizes(&self) -> &[PageSize];
    fn outline(&self) -> &[OutlineItem];

    /// Render a single tile into a caller-provided BGRA8 buffer of length
    /// `req.pixel_size.width * req.pixel_size.height * 4`.
    fn render_tile(
        &self,
        req: &TileRenderRequest,
        buf: &mut [u8],
        cancel: &dyn Fn() -> bool,
    ) -> Result<RenderOutcome, EngineError>;

    /// Render a low-resolution full-page overview (BGRA8) scaled to `target_width_px`.
    fn render_overview(
        &self,
        page: PageIndex,
        target_width_px: u32,
        rotation: PageRotation,
        buf: &mut Vec<u8>,
    ) -> Result<PixelSize, EngineError>;

    /// Extract text and top-down character bounding boxes for a page.
    fn extract_page_text(&self, page: PageIndex) -> Result<PageText, EngineError>;

    /// Extract text with explicit control over automatic OCR on scanned pages.
    fn extract_page_text_with_options(
        &self,
        page: PageIndex,
        _allow_ocr: bool,
        _ocr_mode: OcrMode,
    ) -> Result<PageText, EngineError> {
        self.extract_page_text(page)
    }

    /// Read a page's text as far as the document is needed for it.
    fn begin_page_text(&self, page: PageIndex, mode: OcrMode) -> Result<PageReading, EngineError> {
        self.extract_page_text_with_options(page, true, mode).map(PageReading::Text)
    }

    /// Remember the text of a page that was recognized outside.
    fn keep_page_text(&self, _page: PageIndex, _mode: OcrMode, _text: &PageText) {}

    /// Extract internal and external link annotations on a page.
    fn extract_page_links(&self, page: PageIndex) -> Result<Vec<PageLink>, EngineError>;

    /// Read the highlights, underlines, strikeouts and comments on a page.
    fn extract_page_markups(&self, _page: PageIndex) -> Result<Vec<PageMarkup>, EngineError> {
        Ok(Vec::new())
    }

    /// Analyze interactive AcroForm widgets plus flat tables, checkboxes, and blank lines.
    /// The paragraphs of a page. `text` is what was recognized if the page is a picture.
    fn extract_paragraphs(&self, _page: PageIndex, _text: Option<&PageText>) -> Result<Vec<PageParagraph>, EngineError> {
        Ok(Vec::new())
    }

    fn extract_page_form_layout(
        &self,
        page: PageIndex,
        _page_text: Option<&PageText>,
    ) -> Result<PageFormLayout, EngineError> {
        Ok(PageFormLayout::empty(page))
    }

    /// Free whatever is only kept to make drawing faster.
    fn release_caches(&self) {}

    /// Apply a document edit command, recording a bounded undo snapshot beforehand.
    fn apply_command(&mut self, _cmd: &DocumentCommand) -> Result<MutationSummary, EngineError> {
        Err(EngineError::Edit("editing is not supported by this engine".to_string()))
    }

    /// Undo the most recent mutation, if available.
    fn undo(&mut self) -> Result<Option<MutationSummary>, EngineError> {
        Ok(None)
    }

    /// Redo the most recently undone mutation, if available.
    fn redo(&mut self) -> Result<Option<MutationSummary>, EngineError> {
        Ok(None)
    }

    /// Get ready to write the document in another format. `None` if `save_pdf` has to do it.
    fn begin_export(&self, _mode: &SaveMode) -> Result<Option<Export>, EngineError> {
        Ok(None)
    }

    /// Save the document or extract a subset of pages atomically.
    fn save_pdf(&mut self, _mode: &SaveMode) -> Result<SaveOutcome, EngineError> {
        Err(EngineError::Edit("saving is not supported by this engine".to_string()))
    }

    fn is_dirty(&self) -> bool {
        false
    }
}

/// Optional standalone mutation interface kept for callers that only hold a mutator trait object.
pub trait DocumentMutator {
    fn apply(&mut self, cmd: &DocumentCommand) -> Result<(), EngineError>;
    fn save_to(&self, path: &Path) -> Result<(), EngineError>;
}
