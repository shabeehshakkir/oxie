use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage};
use objc2_foundation::{NSDictionary, NSSize};
use oxie_cache::{
    DualTierCache, JobKey, JobPriority, RenderScheduler, SchedulerEvent, SchedulerRequest, TileBufferPool,
};
use oxie_core::{
    FormFieldKind, NoteKind, PageMarkup,
    AnnotationStore, DocumentCommand, DocumentId, DocumentMetadata, EngineError, HighlightColor,
    InvalidationScope, LayoutConfig, LayoutEngine, LayoutMode, LinkTarget, OutlineItem,
    PageFormLayout, PageIndex, PageLink, PagePoint, PageRect, PageRotation, PageSize, PdfEngine,
    PixelSize, ReadingTheme, SaveMode, ShapeStyle, TileKey, TileRenderRequest, ViewportPoint, ViewportState,
    paper_size_name, plan_tiles, rotate_page_rect, unrotate_page_point,
};
use oxie_core::preview::{Spot, meant_by};
use oxie_core::word::PageParagraph;
use oxie_pdfium::PdfiumEngine;
use oxie_sign::SignatureReport;
use oxie_renderer::{FrameScene, MetalRenderer, OverlayQuad, PageCard, TileDraw};
use oxie_search::{
    DocumentSearchIndex, SearchMatch, SearchOptions, search_index, search_index_detailed,
};

use crate::annotations_io;
use crate::notes::NoteRef;
use crate::inspector::{InspectorSnapshot, format_bytes};
use crate::library::{self, Mark};
use crate::reading_state::{self, PageWatch, SavedDocState};
use crate::recent;
use crate::signing::SignJob;
use crate::translated_page::TranslatedPages;

const MAX_THUMBNAIL_CACHE: usize = 128;
const OVERVIEW_TARGET_WIDTH_PX: u32 = 384;
const THUMBNAIL_TARGET_WIDTH_PX: u32 = 280;

/// The two sets of tools, each with its own toolbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolGroup {
    /// Marks on top of the page. Form fields are left alone.
    Markup,
    /// Typing on the page and in its fields.
    Edit,
}

impl ToolGroup {
    pub fn tools(self) -> &'static [EditTool] {
        match self {
            Self::Markup => &[
                EditTool::Highlight,
                EditTool::Underline,
                EditTool::Strikeout,
                EditTool::Ink,
                EditTool::Shape,
                EditTool::Eraser,
            ],
            Self::Edit => &[EditTool::FormFill, EditTool::Text, EditTool::Sign, EditTool::Fields, EditTool::Eraser],
        }
    }
}

/// Tool selected in the Markup or Edit bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditTool {
    #[default]
    Browse,
    FormFill,
    Sign,
    Highlight,
    Underline,
    Strikeout,
    Text,
    Ink,
    Shape,
    /// Making form fields, buttons and links, not using them.
    Fields,
    Eraser,
}

impl EditTool {
    pub fn label(self) -> &'static str {
        match self {
            Self::Browse => "Browse",
            Self::FormFill => "Form & Table Fill",
            Self::Sign => "Sign",
            Self::Highlight => "Highlight",
            Self::Underline => "Underline",
            Self::Strikeout => "Strikeout",
            Self::Text => "Add Text",
            Self::Ink => "Draw Ink",
            Self::Shape => "Shapes",
            Self::Fields => "Fields & Links",
            Self::Eraser => "Eraser",
        }
    }

    pub fn is_markup_selection(self) -> bool {
        matches!(self, Self::Highlight | Self::Underline | Self::Strikeout)
    }

    pub fn markup_kind(self) -> Option<oxie_core::MarkupKind> {
        match self {
            Self::Highlight => Some(oxie_core::MarkupKind::Highlight),
            Self::Underline => Some(oxie_core::MarkupKind::Underline),
            Self::Strikeout => Some(oxie_core::MarkupKind::Strikeout),
            _ => None,
        }
    }
}

/// Active sub-mode inside Form & Table Fill mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FormFillMode {
    #[default]
    Auto,
    Tick,
    Cross,
    Dot,
    Text,
}

impl FormFillMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Tick => "Tick ✓",
            Self::Cross => "Cross ✕",
            Self::Dot => "Dot ●",
            Self::Text => "Text",
        }
    }

    pub fn check_style(self) -> Option<oxie_core::CheckStyle> {
        match self {
            Self::Tick => Some(oxie_core::CheckStyle::Check),
            Self::Cross => Some(oxie_core::CheckStyle::Cross),
            Self::Dot => Some(oxie_core::CheckStyle::Dot),
            Self::Auto | Self::Text => None,
        }
    }
}

/// Named color swatch shared by the Markup and Edit bars.
pub struct EditSwatch {
    pub label: &'static str,
    pub rgb: (f64, f64, f64),
    pub rgba: [u8; 4],
}

/// Six crisp swatch colors shared by the Edit Bar (Yellow, Green, Blue, Pink, Red, Black).
pub const EDIT_SWATCHES: [EditSwatch; 6] = [
    EditSwatch { label: "Yellow", rgb: (0.98, 0.80, 0.10), rgba: [250, 204, 26, 130] },
    EditSwatch { label: "Green", rgb: (0.20, 0.78, 0.38), rgba: [51, 199, 97, 120] },
    EditSwatch { label: "Blue", rgb: (0.14, 0.52, 1.0), rgba: [36, 133, 255, 115] },
    EditSwatch { label: "Pink", rgb: (0.96, 0.34, 0.56), rgba: [245, 87, 143, 120] },
    EditSwatch { label: "Red", rgb: (0.92, 0.22, 0.22), rgba: [235, 56, 56, 255] },
    EditSwatch { label: "Black", rgb: (0.12, 0.12, 0.14), rgba: [24, 24, 28, 255] },
];

pub fn edit_color_for_index(idx: usize) -> [u8; 4] {
    EDIT_SWATCHES.get(idx).map_or(EDIT_SWATCHES[0].rgba, |s| s.rgba)
}

pub fn edit_rgb_for_rgba(rgba: [u8; 4]) -> (f64, f64, f64) {
    (
        rgba[0] as f64 / 255.0,
        rgba[1] as f64 / 255.0,
        rgba[2] as f64 / 255.0,
    )
}

/// Single- or cross-page text selection using half-open `[start, end)` spans per page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor_page: PageIndex,
    pub anchor_char: usize,
    pub focus_page: PageIndex,
    pub focus_char: usize,
}

impl TextSelection {
    pub fn ordered(self) -> ((PageIndex, usize), (PageIndex, usize)) {
        if (self.anchor_page.0, self.anchor_char) <= (self.focus_page.0, self.focus_char) {
            (
                (self.anchor_page, self.anchor_char),
                (self.focus_page, self.focus_char + 1),
            )
        } else {
            (
                (self.focus_page, self.focus_char),
                (self.anchor_page, self.anchor_char + 1),
            )
        }
    }

    pub fn from_span(page: PageIndex, start: usize, end_exclusive: usize) -> Self {
        let focus = end_exclusive.saturating_sub(1).max(start);
        Self {
            anchor_page: page,
            anchor_char: start,
            focus_page: page,
            focus_char: focus,
        }
    }
}

/// Process-wide shared GPU renderer and memory-budgeted dual-tier cache.
pub struct SharedGraphics {
    pub renderer: MetalRenderer,
    pub cache: DualTierCache,
    pub buffer_pool: Arc<TileBufferPool>,
    pub pdf_engine: PdfiumEngine,
    next_doc_id: u64,
}

impl SharedGraphics {
    pub fn init() -> Result<Self, String> {
        let pdf_engine =
            PdfiumEngine::load_default().map_err(|e| format!("PDFium init failed: {e}"))?;
        let renderer =
            MetalRenderer::new().map_err(|e| format!("Metal renderer init failed: {e}"))?;
        let cache = DualTierCache::default();
        let buffer_pool = Arc::new(TileBufferPool::new(8));
        Ok(Self {
            renderer,
            cache,
            buffer_pool,
            pdf_engine,
            next_doc_id: 1,
        })
    }

    pub fn alloc_doc_id(&mut self) -> DocumentId {
        let id = DocumentId(self.next_doc_id);
        self.next_doc_id += 1;
        id
    }

    pub fn release_evicted(&mut self, evicted: oxie_cache::EvictedSlices) {
        for s in evicted.overview_slices {
            self.renderer.overview_pool.release_slice(s);
        }
        for s in evicted.tile_slices {
            self.renderer.tile_pool.release_slice(s);
        }
    }

    pub fn trim_memory(
        &mut self,
        ratio: f32,
        keep_pages: &HashSet<(DocumentId, PageIndex)>,
        keep_tiles: &HashSet<TileKey>,
    ) {
        let evicted = self.cache.trim_to_fraction(ratio, keep_pages, keep_tiles);
        self.release_evicted(evicted);
        self.buffer_pool.clear();
    }
}

pub type SharedGraphicsHandle = Rc<RefCell<SharedGraphics>>;

/// What became of the document's file since it was opened or saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whereabouts {
    Same,
    /// Moved or renamed.
    Moved(PathBuf),
    /// Something else wrote to it.
    Changed,
    Gone,
}

type OnCopied = Box<dyn FnOnce(Result<(), String>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSave {
    Stay,
    Close,
    Quit,
}

/// All state belonging to one open PDF document tab/window.
pub struct DocumentTabState {
    pub doc_id: DocumentId,
    pub path: PathBuf,
    /// It was opened with this, so no picture of it is kept.
    pub password: Option<String>,
    /// The file itself, which stays the same when it is moved, and what it was like.
    file: Option<(std::fs::File, crate::kept_text::Stamp)>,
    /// The document goes by another file name than before.
    pub name_changed: bool,
    /// There are edits that are not kept on the side yet.
    pub draft_due: bool,
    pub draft_planned: bool,
    /// Copies the worker is making, and who waits for them.
    pub copies: Vec<(PathBuf, OnCopied)>,
    pub file_size_bytes: u64,
    pub metadata: DocumentMetadata,
    pub title: String,
    pub page_sizes: Vec<PageSize>,
    pub outline: Vec<OutlineItem>,
    pub layout: LayoutEngine,
    pub viewport: ViewportState,
    pub rotation: PageRotation,
    pub bookmarks: Vec<PageIndex>,
    /// Notes older versions kept beside the PDF. New ones go into the PDF itself.
    pub annotations: AnnotationStore,
    /// Highlights and comments in the PDF, by page.
    pub markups: HashMap<PageIndex, Vec<PageMarkup>>,
    /// Next page to read markups from.
    markup_scan: u32,
    /// Where to look for the first match of a search that began in the library.
    match_page: Option<PageIndex>,
    pub active_highlight_color: HighlightColor,
    pub active_edit_color: [u8; 4],
    pub edit_tool: EditTool,
    pub shape_style: ShapeStyle,
    pub highlight_mode: bool,
    pub close_highlight_bar_requested: bool,
    pub is_dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
    pub status_flash: Option<String>,
    /// What went wrong, and why.
    pub last_error: Option<(&'static str, String)>,
    pub structure_changed: bool,
    pub hand_tool: bool,
    pub reading_ruler: bool,
    pub cursor_y_screen: Option<f32>,
    pub scheduler: RenderScheduler,
    pub search_index: DocumentSearchIndex,
    pub search_query: String,
    pub search_options: SearchOptions,
    pub search_matches: Vec<SearchMatch>,
    pub search_error: Option<String>,
    pub active_match: Option<usize>,
    pub links: HashMap<PageIndex, Vec<PageLink>>,
    pub links_requested: HashSet<PageIndex>,
    pub form_layouts: HashMap<PageIndex, PageFormLayout>,
    /// Resolution of scanned pages, in pixels per point.
    scan_resolution: HashMap<PageIndex, f32>,
    /// What to do once the document is saved.
    pub after_save: AfterSave,
    pub form_requested: HashSet<PageIndex>,
    /// Pages that were edited since their layout was read.
    stale_layouts: HashSet<PageIndex>,
    /// Paragraphs of pages that were translated. `None` while a page is read.
    paragraphs: HashMap<PageIndex, Option<Rc<Vec<PageParagraph>>>>,
    /// Where the paragraph is that was clicked in the translation.
    pub shown_areas: Option<(PageIndex, Vec<PageRect>)>,
    /// What is drawn in place of the words on the pages, while they are shown in another language.
    translated: Option<Arc<TranslatedPages>>,
    /// Where that is, without having to wait for a page that is being drawn.
    translated_areas: HashMap<PageIndex, Vec<PageRect>>,
    /// Tiles from before this one may show words that are not to be seen any more.
    translated_since: u64,
    /// The field, button or link that is being changed, which is drawn by its tool.
    pub picked_control: Option<(PageIndex, u32)>,
    pub form_has_text: HashSet<PageIndex>,
    pub ocr_pages: HashSet<PageIndex>,
    ocr_notified: bool,
    pub pending_text_refresh: HashSet<PageIndex>,
    pub form_mode: FormFillMode,
    /// Size of new text placed with the Text tool.
    pub text_size_pt: f32,
    pub hover_page_pt: Option<(PageIndex, PagePoint)>,
    pub hovered_field: Option<(PageIndex, u32)>,
    pub active_inline_field: Option<(PageIndex, u32)>,
    /// Fields typed in this session, so Tab can return to them once they hold text.
    filled_rects: HashMap<PageIndex, Vec<PageRect>>,
    /// Edits submitted but not yet applied by the PDF worker.
    pending_edits: usize,
    pub selection: Option<TextSelection>,
    pub thumbnails: HashMap<PageIndex, Retained<NSImage>>,
    pub thumbnail_order: VecDeque<PageIndex>,
    pub thumbnails_dirty: bool,
    pub outline_dirty: bool,
    pub search_results_dirty: bool,
    pub bookmarks_dirty: bool,
    pub status_dirty: bool,
    pub needs_redraw: bool,
    /// Places marked for redaction, but not removed yet.
    pub redact_marks: Vec<oxie_core::RedactionRegion>,
    pub text_pages_ready: Vec<PageIndex>,
    pub shared: SharedGraphicsHandle,
    pub initial_saved_page: Option<PageIndex>,
    page_watch: PageWatch,
    next_index_page: u32,
    /// Somebody needs the text of every page.
    read_all: bool,
    /// Whether pages nobody asked for may be read, and when that was looked up.
    may_read_ahead: Option<(std::time::Instant, bool)>,
    /// The file whose text is to be kept once all of it has been read.
    keep_text: Option<crate::kept_text::Stamp>,
    /// The certificate signatures in the file, once checked.
    pub signatures: Vec<SignatureReport>,
    signature_check: Arc<parking_lot::Mutex<Option<Vec<SignatureReport>>>>,
    /// A certificate signature waiting for the edited document to be written out.
    pub sign_job: Option<SignJob>,
    pub sign_ready: bool,
    /// What a link leads to, drawn for a visit of the pointer, and its size on the screen.
    pub preview: Option<(u64, Retained<NSImage>, objc2_foundation::NSSize)>,
    /// The edited document on its way to the printer, and whether it has been written out.
    pub print_copy: Option<(PathBuf, bool)>,
    pub pending_reveal_path: Option<PathBuf>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

fn held(path: &Path) -> Option<(std::fs::File, crate::kept_text::Stamp)> {
    Some((std::fs::File::open(path).ok()?, crate::kept_text::Stamp::of(path)?))
}

/// Where an open file is now, even after it was moved.
fn current_path(file: &std::fs::File) -> Option<PathBuf> {
    let mut path = [0_u8; libc::PATH_MAX as usize];
    // SAFETY: The buffer is as long as F_GETPATH asks for.
    let found = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) };
    let path = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
    (found != -1 && !path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

impl DocumentTabState {
    pub fn open(
        shared: SharedGraphicsHandle,
        path: &Path,
        password: Option<&str>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, EngineError> {
        let wake_for_checks = Arc::clone(&wake);
        let file_size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let saved = reading_state::load_doc_state(path);
        let page_watch = PageWatch::new(saved.as_ref());
        // A PDF with a password leaves nothing behind.
        let stamp = if password.is_none() { crate::kept_text::Stamp::of(path) } else { None };

        let (doc_id, session, pool) = {
            let mut g = shared.borrow_mut();
            let doc_id = g.alloc_doc_id();
            let session = g.pdf_engine.open_file(path, password)?;
            let pool = Arc::clone(&g.buffer_pool);
            (doc_id, session, pool)
        };

        let meta = session.metadata().clone();
        let title = crate::library::read(|l| l.titles.get(path).cloned())
            .unwrap_or_else(|| original_title(&meta, path));
        let page_sizes = session.page_sizes().to_vec();
        let outline = session.outline().to_vec();

        let (mode, theme, rotation, bookmarks, initial_saved_page) = if let Some(s) = saved {
            let max = meta.page_count.saturating_sub(1);
            let pg = PageIndex::new(s.last_page.min(max));
            let bms: Vec<PageIndex> = s
                .bookmarks
                .into_iter()
                .filter(|&p| p < meta.page_count)
                .map(PageIndex::new)
                .collect();
            (
                s.layout_mode,
                s.theme,
                s.rotation,
                bms,
                if pg.0 > 0 { Some(pg) } else { None },
            )
        } else {
            (
                LayoutMode::ContinuousSingle,
                ReadingTheme::Normal,
                PageRotation::Deg0,
                Vec::new(),
                None,
            )
        };

        let layout = LayoutEngine::build_with_rotation(
            &page_sizes,
            mode,
            rotation,
            LayoutConfig::default(),
        );
        let mut viewport = ViewportState::default();
        viewport.layout_mode = mode;
        viewport.theme = theme;
        viewport.rotation = rotation;

        let kept = stamp.and_then(|s| crate::kept_text::load(path, s, meta.page_count));
        let keep_text = stamp.filter(|_| kept.is_none());
        let search_index = kept.unwrap_or_else(|| DocumentSearchIndex::new(meta.page_count));
        let annotations = AnnotationStore::from_items(annotations_io::load_annotations(path));
        let epoch = Arc::new(AtomicU64::new(1));
        let scheduler = RenderScheduler::spawn(session, epoch, pool, Some(wake));

        let mut state = Self {
            doc_id,
            path: path.to_path_buf(),
            password: password.map(str::to_string),
            file: held(path),
            name_changed: false,
            draft_due: false,
            draft_planned: false,
            copies: Vec::new(),
            file_size_bytes,
            metadata: meta,
            title,
            page_sizes,
            outline,
            layout,
            viewport,
            rotation,
            bookmarks,
            annotations,
            markups: HashMap::new(),
            markup_scan: 0,
            match_page: None,
            active_highlight_color: HighlightColor::Yellow,
            active_edit_color: EDIT_SWATCHES[0].rgba,
            edit_tool: EditTool::Browse,
            shape_style: ShapeStyle::default(),
            highlight_mode: false,
            close_highlight_bar_requested: false,
            is_dirty: false,
            can_undo: false,
            can_redo: false,
            undo_label: None,
            redo_label: None,
            status_flash: None,
            last_error: None,
            structure_changed: false,
            hand_tool: false,
            reading_ruler: false,
            cursor_y_screen: None,
            scheduler,
            search_index,
            search_query: String::new(),
            search_options: SearchOptions::default(),
            search_matches: Vec::new(),
            search_error: None,
            active_match: None,
            links: HashMap::new(),
            links_requested: HashSet::new(),
            form_layouts: HashMap::new(),
            scan_resolution: HashMap::new(),
            after_save: AfterSave::Stay,
            form_requested: HashSet::new(),
            stale_layouts: HashSet::new(),
            paragraphs: HashMap::new(),
            shown_areas: None,
            translated: None,
            translated_areas: HashMap::new(),
            translated_since: 0,
            picked_control: None,
            form_has_text: HashSet::new(),
            ocr_pages: HashSet::new(),
            ocr_notified: false,
            pending_text_refresh: HashSet::new(),
            form_mode: FormFillMode::Auto,
            text_size_pt: 12.0,
            hover_page_pt: None,
            hovered_field: None,
            active_inline_field: None,
            filled_rects: HashMap::new(),
            pending_edits: 0,
            selection: None,
            thumbnails: HashMap::new(),
            thumbnail_order: VecDeque::new(),
            thumbnails_dirty: false,
            outline_dirty: false,
            search_results_dirty: false,
            bookmarks_dirty: true,
            status_dirty: true,
            needs_redraw: true,
            redact_marks: Vec::new(),
            text_pages_ready: Vec::new(),
            pending_reveal_path: None,
            shared,
            initial_saved_page,
            page_watch,
            next_index_page: 0,
            read_all: false,
            may_read_ahead: None,
            keep_text,
            signatures: Vec::new(),
            signature_check: Arc::default(),
            sign_job: None,
            print_copy: None,
            preview: None,
            sign_ready: false,
            wake: wake_for_checks,
        };
        state.check_signatures();

        // Start indexing text in the background right away for instant selection & smart outline.
        state.schedule_background_indexing(12);
        state.request_markups(PageIndex::new(0));
        // The opening screen shows it.
        state.request_thumbnail(PageIndex::new(0));
        Ok(state)
    }

    pub fn save_reading_state(&self) {
        if crate::new_pdf::is_untitled(&self.path) {
            return;
        }
        let saved = SavedDocState {
            last_page: self.active_page().0,
            zoom: self.viewport.zoom,
            layout_mode: self.viewport.layout_mode,
            theme: self.viewport.theme,
            rotation: self.rotation,
            bookmarks: self.bookmarks.iter().map(|p| p.0).collect(),
            seen: Some(self.page_watch.pages(Instant::now(), self.page_count())),
        };
        self.leave_want_to_read(&saved);
        reading_state::save_doc_state(&self.path, &saved);
    }

    /// Take the PDF off Want to Read once it was read to the end. One that was finished before
    /// stays, as it was put there to be read again.
    fn leave_want_to_read(&self, now: &SavedDocState) {
        let path = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let mark = library::read(|l| l.mark_of(&path));
        if mark != Some(Mark::WantToRead) {
            return;
        }
        let before = reading_state::load_doc_state(&path).map(|s| s.place());
        if reading_state::just_finished(before, now.place(), self.page_count()) {
            library::edit(|l| l.set_mark(&[path], None));
        }
    }

    /// Take note of what is being read, whenever that may have changed.
    pub fn watch_page(&mut self, in_front: bool) {
        let mut shown = self.layout.row(self.active_page());
        // Slides often fit several at a time. More than a few are an overview.
        let view = self.viewport.visible_doc_rect();
        let whole = |i: &usize| {
            let r = self.layout.pages()[*i].rect;
            r.y >= view.y && r.y + r.height <= view.y + view.height
        };
        let mut wholes = self.layout.visible_pages(view).filter(whole);
        if let Some(first) = wholes.next() {
            let last = wholes.next_back().unwrap_or(first);
            if last - first < 4 {
                shown = shown.start.min(first)..shown.end.max(last + 1);
            }
        }
        let pages = if in_front { shown.start as u32..shown.end as u32 } else { 0..0 };
        self.page_watch.show(pages, Instant::now(), self.page_count());
    }

    pub fn page_count(&self) -> u32 {
        self.page_sizes.len() as u32
    }

    pub fn active_page(&self) -> PageIndex {
        self.viewport
            .active_page(&self.layout)
            .unwrap_or(PageIndex::new(0))
    }

    pub fn save_annotations(&self) {
        annotations_io::save_annotations(&self.path, &self.annotations.all_sorted());
    }

    pub fn update_annotation(&mut self, id: u64, note: String, color: HighlightColor) {
        self.annotations.update_note(id, note);
        self.annotations.update_color(id, color);
        self.save_annotations();
        self.bookmarks_dirty = true;
        self.needs_redraw = true;
    }

    pub fn remove_annotation(&mut self, id: u64) {
        if self.annotations.remove(id) {
            self.save_annotations();
            self.bookmarks_dirty = true;
            self.needs_redraw = true;
        }
    }

    pub fn count_term_in_pdf(&self, term: &str) -> usize {
        if term.trim().is_empty() {
            0
        } else {
            search_index(&self.search_index, term.trim(), SearchOptions::default()).len()
        }
    }

    pub fn submit_command(&mut self, cmd: DocumentCommand) {
        self.pending_edits += 1;
        self.scheduler.submit(SchedulerRequest::ApplyCommand(cmd));
    }

    /// Whether anything is left to save, edits still being applied included.
    pub fn has_changes(&self) -> bool {
        self.is_dirty || self.pending_edits > 0
    }

    /// Check the certificate signatures in the file, away from the main thread.
    fn check_signatures(&self) {
        let (path, found, wake) = (self.path.clone(), Arc::clone(&self.signature_check), Arc::clone(&self.wake));
        std::thread::spawn(move || {
            let Ok(file) = std::fs::File::open(&path) else {
                return;
            };
            // SAFETY: Read only. Oxie replaces files instead of writing into them.
            let Ok(bytes) = (unsafe { memmap2::Mmap::map(&file) }) else {
                return;
            };
            *found.lock() = Some(oxie_sign::check(&bytes).unwrap_or_default());
            wake();
        });
    }

    /// Whether blanks that Oxie found by itself respond to the pointer. They are guesses, so
    /// only once filling in forms was asked for. Real form fields always work.
    pub fn fills_flat(&self) -> bool {
        self.edit_tool == EditTool::FormFill
    }

    /// Whether the screen shows every edit made so far.
    pub fn is_page_view_current(&self) -> bool {
        if self.pending_edits > 0 {
            return false;
        }
        let g = self.shared.borrow();
        plan_tiles(
            self.doc_id,
            &self.layout,
            self.viewport.visible_doc_rect(),
            self.viewport.zoom,
            self.viewport.backing_scale,
            self.rotation,
            0.0,
        )
        .iter()
        .all(|t| !t.is_visible || g.cache.contains_tile(&t.key))
    }

    /// The file is known as it is now.
    pub fn note_file(&mut self) {
        self.file = held(&self.path);
    }

    /// Where the file is, asking the system only about this one file.
    pub fn whereabouts(&self) -> Whereabouts {
        let Some((file, stamp)) = &self.file else { return Whereabouts::Same };
        let Ok(own) = file.metadata() else { return Whereabouts::Same };
        let is_own = |path: &Path| std::fs::metadata(path).is_ok_and(|m| (m.dev(), m.ino()) == (own.dev(), own.ino()));
        if is_own(&self.path) {
            let same = crate::kept_text::Stamp::of(&self.path) == Some(*stamp);
            return if same { Whereabouts::Same } else { Whereabouts::Changed };
        }
        // Many apps save by putting a new file in the place of the old one.
        if self.path.exists() {
            return Whereabouts::Changed;
        }
        let in_trash = |p: &Path| p.components().any(|c| c.as_os_str() == ".Trash" || c.as_os_str() == ".Trashes");
        match current_path(file).filter(|p| is_own(p) && !in_trash(p)) {
            Some(path) => Whereabouts::Moved(path),
            None => Whereabouts::Gone,
        }
    }

    /// The document is the file at `path` from now on.
    pub fn adopt(&mut self, path: PathBuf) {
        let old = std::mem::replace(&mut self.path, path);
        if old != self.path {
            crate::new_pdf::discard(&old);
        }
        self.note_file();
        self.file_size_bytes = std::fs::metadata(&self.path).map_or(self.file_size_bytes, |m| m.len());
        self.title = crate::library::read(|l| l.titles.get(&self.path).cloned()).unwrap_or_else(|| self.original_title());
        self.save_reading_state();
        if !self.annotations.all_sorted().is_empty() {
            self.save_annotations();
        }
        self.keep_text = None;
        self.name_changed = true;
    }

    /// Keep the latest edits on the side, in case Oxie does not get to save them.
    pub fn keep_draft(&mut self) {
        const TOO_LARGE: u64 = 300 * 1024 * 1024;
        self.draft_planned = false;
        if !std::mem::take(&mut self.draft_due) || !self.has_changes() || self.file_size_bytes > TOO_LARGE {
            return;
        }
        if let Some(drafts) = crate::drafts::all().filter(|d| d.prepare()) {
            self.submit_save(SaveMode::WorkingCopy { path: drafts.file_for(&self.path) });
        }
    }

    pub fn forget_draft(&self) {
        if let Some(drafts) = crate::drafts::all() {
            drafts.forget(&self.path);
        }
    }

    /// The user does not want what is not saved.
    pub fn throw_away(&self) {
        self.forget_draft();
        crate::new_pdf::discard(&self.path);
    }

    /// Whether `path` is where unsaved edits are kept, and no longer or not yet useful otherwise.
    fn is_draft(&self, path: &Path) -> bool {
        crate::drafts::all().is_some_and(|d| d.file_for(&self.path) == path)
    }

    pub fn submit_undo(&mut self) {
        self.scheduler.submit(SchedulerRequest::Undo);
    }

    pub fn submit_redo(&mut self) {
        self.scheduler.submit(SchedulerRequest::Redo);
    }

    pub fn original_title(&self) -> String {
        original_title(&self.metadata, &self.path)
    }

    pub fn submit_save(&mut self, mode: SaveMode) {
        self.scheduler.submit(SchedulerRequest::Save(mode));
    }

    pub fn set_highlight_color_synced(&mut self, color: HighlightColor) {
        self.active_highlight_color = color;
        let idx = color.to_u8() as usize;
        if let Some(s) = EDIT_SWATCHES.get(idx) {
            self.active_edit_color = s.rgba;
        }
    }

    /// Returns a high-contrast ink color for form marks and text edits.
    /// Falls back to crisp dark navy-black when a bright highlighter swatch (like yellow) is active.
    pub fn form_ink_color(&self) -> [u8; 4] {
        let [r, g, b, _] = self.active_edit_color;
        let lum = (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0;
        if lum > 0.68 {
            [22, 26, 36, 255]
        } else {
            [r, g, b, 255]
        }
    }

    /// Record typed text in the current layout without waiting for re-analysis.
    pub fn note_field_filled(&mut self, page: PageIndex, rect: PageRect, text: &str) {
        let filled = self.filled_rects.entry(page).or_default();
        if !filled.contains(&rect) {
            filled.push(rect);
        }
        let Some(layout) = self.form_layouts.get_mut(&page) else {
            return;
        };
        layout.filled_rects.push(rect);
        let Some(id) = layout.field_at_rect(rect).map(|f| f.id) else {
            return;
        };
        if let Some(field) = layout.fields.iter_mut().find(|f| f.id == id) {
            match &mut field.kind {
                FormFieldKind::TextField { value, .. } => *value = text.to_string(),
                FormFieldKind::TableCell { existing_text, .. }
                | FormFieldKind::CombField { existing_text, .. }
                | FormFieldKind::BlankLine { existing_text } => *existing_text = text.to_string(),
                _ => {}
            }
        }
    }

    /// Whether `page` can be on screen: single page mode shows only the active one.
    pub fn shows_page(&self, page: PageIndex) -> bool {
        self.viewport.layout_mode != LayoutMode::SinglePage || page == self.active_page()
    }

    /// Scroll the least amount needed to bring a field clear of the window chrome.
    pub fn scroll_field_into_view(&mut self, page: PageIndex, rect: PageRect) {
        const TOP: f32 = 110.0;
        const BOTTOM: f32 = 110.0;
        if !self.shows_page(page) {
            let layout = self.layout.clone();
            self.viewport.jump_to_page(page, &layout, false);
            self.bump_and_request();
        }
        let Some([x, y, w, h]) = self.page_rect_to_screen(page, rect) else {
            return;
        };
        let (vw, vh) = (self.viewport.viewport_width, self.viewport.viewport_height);
        let dy = if y < TOP {
            y - TOP
        } else if y + h > vh - BOTTOM {
            y + h - (vh - BOTTOM)
        } else {
            0.0
        };
        let dx = if x < 16.0 {
            x - 16.0
        } else if x + w > vw - 16.0 {
            (x + w - (vw - 16.0)).min(x - 16.0)
        } else {
            0.0
        };
        if dx != 0.0 || dy != 0.0 {
            let layout = self.layout.clone();
            self.viewport.scroll_by(dx, dy, &layout);
            self.bump_and_request();
        }
    }

    /// Screen-space bounding rect for a page rect under current zoom, scroll, and rotation.
    pub fn page_rect_to_screen(&self, page: PageIndex, rect: PageRect) -> Option<[f32; 4]> {
        let page_layout = self.layout.page(page)?;
        let orig = self.page_sizes.get(page.as_usize()).copied()?;
        let rr = rotate_page_rect(rect, orig, self.rotation);
        Some(self.viewport.doc_rect_to_screen(oxie_core::DocRect::new(
            page_layout.rect.x + rr.x,
            page_layout.rect.y + rr.y,
            rr.width,
            rr.height,
        )))
    }

    /// Whether what is known about the fields of a page includes every edit so far.
    pub fn layout_is_current(&self, page: PageIndex) -> bool {
        self.pending_edits == 0 && !self.stale_layouts.contains(&page) && self.form_layouts.contains_key(&page)
    }

    /// What the button at a point does.
    pub fn button_at(&self, pt: ViewportPoint) -> Option<&oxie_core::ControlAction> {
        let (page, at) = self.screen_to_page_point(pt)?;
        let controls = &self.form_layouts.get(&page)?.controls;
        controls.iter().rev().find_map(|c| match &c.control.kind {
            oxie_core::ControlKind::Button { action, .. } if c.control.rect.contains(at) => Some(action),
            _ => None,
        })
    }

    pub fn go_to_page(&mut self, page: PageIndex) {
        let layout = self.layout.clone();
        self.viewport.jump_to_page(page, &layout, true);
        self.bump_and_request();
    }

    pub fn selection_snapshot(&self) -> Option<(PageIndex, Vec<PageRect>, String)> {
        let sel = self.selection?;
        let page = sel.anchor_page;
        let text = self.search_index.page_text(page)?;
        let ((p0, c0), (p1, c1)) = sel.ordered();
        let lo = if p0 == page { c0 } else { 0 };
        let hi = if p1 == page { c1 } else { text.chars.len() };
        let rects = text.selection_rects(lo, hi);
        let quote = text.clean_text(lo, hi);
        if rects.is_empty() || quote.is_empty() {
            None
        } else {
            Some((page, rects, quote))
        }
    }

    pub fn is_bookmarked(&self, page: PageIndex) -> bool {
        self.bookmarks.contains(&page)
    }

    pub fn toggle_bookmark(&mut self, page: PageIndex) -> bool {
        let added = if let Some(pos) = self.bookmarks.iter().position(|&p| p == page) {
            self.bookmarks.remove(pos);
            false
        } else {
            self.bookmarks.push(page);
            self.bookmarks.sort_unstable();
            true
        };
        self.bookmarks_dirty = true;
        self.thumbnails_dirty = true;
        self.save_reading_state();
        added
    }

    pub fn effective_outline(&self) -> (Vec<OutlineItem>, bool) {
        if !self.outline.is_empty() {
            (self.outline.clone(), false)
        } else {
            (self.search_index.detected_outline(), true)
        }
    }

    pub fn set_layout_mode(&mut self, mode: LayoutMode) {
        if self.viewport.layout_mode == mode {
            return;
        }
        let layout = LayoutEngine::build_with_rotation(
            &self.page_sizes,
            mode,
            self.rotation,
            LayoutConfig::default(),
        );
        self.viewport.change_layout(&self.layout, &layout);
        self.viewport.layout_mode = mode;
        self.layout = layout;
        self.bump_and_request();
        self.save_reading_state();
    }

    pub fn set_rotation(&mut self, rotation: PageRotation) {
        if self.rotation == rotation {
            return;
        }
        self.rotation = rotation;
        self.viewport.rotation = rotation;
        let layout = LayoutEngine::build_with_rotation(
            &self.page_sizes,
            self.viewport.layout_mode,
            rotation,
            LayoutConfig::default(),
        );
        {
            let mut g = self.shared.borrow_mut();
            let freed = g.cache.clear_overviews_for_document(self.doc_id);
            for s in freed {
                g.renderer.overview_pool.release_slice(s);
            }
        }
        self.viewport.change_layout(&self.layout, &layout);
        self.layout = layout;
        self.bump_and_request();
        self.save_reading_state();
    }

    pub fn set_theme(&mut self, theme: ReadingTheme) {
        self.viewport.theme = theme;
        self.needs_redraw = true;
        self.status_dirty = true;
        self.save_reading_state();
    }

    pub fn bump_and_request(&mut self) {
        let cur_epoch = self.scheduler.bump_epoch();
        self.schedule_visible_work(cur_epoch);
        self.needs_redraw = true;
        self.status_dirty = true;
    }

    fn sync_zoom_limit(&mut self) {
        let resolution = self.scan_resolution.get(&self.active_page()).copied();
        self.viewport.set_image_resolution(resolution);
    }

    /// Pages and tiles on screen, which must stay in memory.
    pub fn on_screen(&self) -> (HashSet<(DocumentId, PageIndex)>, HashSet<TileKey>) {
        let vp_doc = self.viewport.visible_doc_rect();
        let pages = self.layout.pages()[self.layout.visible_pages(vp_doc)]
            .iter()
            .map(|p| (self.doc_id, p.page))
            .collect();
        let tiles = plan_tiles(
            self.doc_id,
            &self.layout,
            vp_doc,
            self.viewport.zoom,
            self.viewport.backing_scale,
            self.rotation,
            0.0,
        )
        .into_iter()
        .filter(|t| t.is_visible)
        .map(|t| t.key)
        .collect();
        (pages, tiles)
    }

    pub fn schedule_visible_work(&mut self, cur_epoch: u64) {
        self.sync_zoom_limit();
        let vp_doc = self.viewport.visible_doc_rect();
        let visible_range = self.layout.visible_pages(vp_doc);

        let tiles = plan_tiles(
            self.doc_id,
            &self.layout,
            vp_doc,
            self.viewport.zoom,
            self.viewport.backing_scale,
            self.rotation,
            0.75,
        );

        let g = self.shared.borrow();
        for spec in tiles {
            if !g.cache.contains_tile(&spec.key) {
                self.scheduler.submit(SchedulerRequest::RenderTile {
                    key: spec.key,
                    req: TileRenderRequest {
                        page: spec.key.page,
                        scale_px_per_pt: spec.key.zoom_bucket.scale(),
                        page_clip_pt: spec.page_clip_pt,
                        pixel_size: spec.pixel_size,
                        tile_origin_px: spec.tile_origin_px,
                        rotation: self.rotation,
                    },
                    epoch: cur_epoch,
                    priority: if spec.is_visible {
                        JobPriority::VisibleTile
                    } else {
                        JobPriority::Prefetch
                    },
                });
            }
        }

        // Have the neighbours ready so that turning the page is instant.
        let overviews = if self.viewport.layout_mode == LayoutMode::SinglePage {
            visible_range.start.saturating_sub(1)
                ..(visible_range.end + 1).min(self.layout.page_count())
        } else {
            visible_range.clone()
        };
        for page_layout in &self.layout.pages()[overviews] {
            let page = page_layout.page;
            if !g.cache.contains_overview(self.doc_id, page) {
                self.scheduler.submit(SchedulerRequest::RenderOverview {
                    doc_id: self.doc_id,
                    page,
                    target_width_px: OVERVIEW_TARGET_WIDTH_PX,
                    rotation: self.rotation,
                    epoch: cur_epoch,
                    priority: JobPriority::VisibleOverview,
                });
            }
            if self.links_requested.insert(page) {
                self.scheduler.submit(SchedulerRequest::ExtractLinks {
                    doc_id: self.doc_id,
                    page,
                });
            }
        }
        drop(g);

        // Prioritize text extraction for visible pages plus 1 neighbor on each side
        // so Force Click, long-press, and text selection work immediately on any page.
        let total = self.page_count();
        if total > 0 && visible_range.start < visible_range.end {
            let p_lo = visible_range.start.saturating_sub(1);
            let p_hi = (visible_range.end + 1).min(total as usize);
            for p_idx in p_lo..p_hi {
                let pg = PageIndex::new(p_idx as u32);
                self.ensure_page_text_priority(pg);
                if self.search_index.has_page(pg)
                    && !self.pending_text_refresh.contains(&pg)
                    && self.form_requested.insert(pg)
                {
                    self.form_has_text.insert(pg);
                    let pt = self.search_index.page_text(pg).cloned();
                    self.scheduler.submit(SchedulerRequest::ExtractFormLayout {
                        doc_id: self.doc_id,
                        page: pg,
                        page_text: pt,
                    });
                }
            }
        }

        self.schedule_background_indexing(4);
        self.search_index.close_old_pages();
    }

    /// The paragraphs of a page. They are read first if they are not known yet, and then the page
    /// is in `text_pages_ready`.
    pub fn paragraphs_of(&mut self, page: PageIndex) -> Option<Rc<Vec<PageParagraph>>> {
        if let Some(known) = self.paragraphs.get(&page) {
            return known.clone();
        }
        if !self.search_index.has_page(page) || self.pending_text_refresh.contains(&page) {
            // A scan has to be recognized before.
            self.ensure_page_text_priority(page);
            return None;
        }
        self.paragraphs.insert(page, None);
        let page_text = self.search_index.page_text(page).cloned();
        self.scheduler.submit(SchedulerRequest::ExtractParagraphs { doc_id: self.doc_id, page, page_text });
        None
    }

    pub fn is_in_view(&self, page: PageIndex) -> bool {
        self.layout.visible_pages(self.viewport.visible_doc_rect()).contains(&page.as_usize())
    }

    /// Draw these translations in the place of the paragraphs of a page.
    pub fn show_translated(&mut self, page: PageIndex, items: Vec<(PageParagraph, String)>) {
        let Some(size) = self.page_sizes.get(page.as_usize()).copied() else { return };
        let pages = match &self.translated {
            Some(pages) => pages.clone(),
            None if items.is_empty() => return,
            None => {
                let pages = Arc::new(TranslatedPages::default());
                self.scheduler.set_painter(Some(pages.clone()));
                self.translated = Some(pages.clone());
                pages
            }
        };
        let areas = items.iter().flat_map(|(p, _)| p.areas.clone()).collect();
        if pages.put(page, size, items) {
            self.translated_areas.insert(page, areas);
            self.redraw_translated(Some(page));
        }
    }

    /// Show all pages as they are again.
    pub fn show_as_printed(&mut self) {
        if self.translated.take().is_some() {
            self.translated_areas.clear();
            self.scheduler.set_painter(None);
            self.redraw_translated(None);
        }
    }

    fn redraw_translated(&mut self, page: Option<PageIndex>) {
        self.shared.borrow_mut().cache.mark_stale(self.doc_id, page);
        self.bump_and_request();
        self.translated_since = self.scheduler.epoch();
    }

    pub fn ensure_page_text_priority(&mut self, page: PageIndex) {
        if !self.search_index.has_page(page) {
            self.scheduler.submit(SchedulerRequest::ExtractText {
                doc_id: self.doc_id,
                page,
                priority: JobPriority::VisibleText,
            });
        }
    }

    pub fn request_thumbnail(&self, page: PageIndex) {
        if self.thumbnails.contains_key(&page) {
            return;
        }
        self.scheduler.submit(SchedulerRequest::RenderThumbnail {
            doc_id: self.doc_id,
            page,
            target_width_px: THUMBNAIL_TARGET_WIDTH_PX,
        });
    }

    fn request_markups(&self, page: PageIndex) {
        if page.0 < self.page_count() {
            self.scheduler.submit(SchedulerRequest::ExtractMarkups {
                doc_id: self.doc_id,
                page,
            });
        }
    }

    /// Move on to the next page of the markup scan once `page` is done.
    fn continue_markup_scan(&mut self, page: PageIndex) {
        if page.0 == self.markup_scan {
            self.markup_scan += 1;
            self.request_markups(PageIndex::new(self.markup_scan));
        }
    }

    /// Bring part of a page on screen.
    pub fn reveal_rect(&mut self, page: PageIndex, rect: PageRect) {
        if let Some(orig) = self.page_sizes.get(page.as_usize()).copied() {
            let rr = rotate_page_rect(rect, orig, self.rotation);
            self.viewport.reveal_page_point(
                page,
                PagePoint::new(rr.x + rr.width * 0.5, rr.y + rr.height * 0.5),
                &self.layout,
            );
            self.bump_and_request();
        }
    }

    fn schedule_background_indexing(&mut self, batch: u32) {
        let total = self.page_count();
        if self.next_index_page >= total || !(self.read_all || self.reads_ahead()) {
            return;
        }
        let mut left = batch;
        while self.next_index_page < total && left > 0 {
            let page = PageIndex::new(self.next_index_page);
            self.next_index_page += 1;
            if self.search_index.has_page(page) {
                continue;
            }
            self.scheduler.submit(SchedulerRequest::ExtractText {
                doc_id: self.doc_id,
                page,
                priority: JobPriority::TextExtract,
            });
            left -= 1;
        }
    }

    /// On battery only the pages around the one being read are read, until more are needed.
    fn reads_ahead(&mut self) -> bool {
        const GOOD_FOR: std::time::Duration = std::time::Duration::from_secs(30);
        if let Some((_, may)) = self.may_read_ahead.filter(|(at, _)| at.elapsed() < GOOD_FOR) {
            return may;
        }
        let power = crate::power::now();
        let may = !power.on_battery && !power.low_power;
        self.may_read_ahead = Some((std::time::Instant::now(), may));
        may
    }

    /// Once every page has been read there is no hurry, and the text can be kept.
    fn text_was_read(&mut self) {
        if !self.search_index.is_complete() {
            return;
        }
        self.scheduler.set_hurry(false);
        if let Some(stamp) = self.keep_text.take() {
            crate::kept_text::save(&self.path, stamp, &self.search_index);
        }
    }

    pub fn drain_worker_events(&mut self) -> bool {
        if let Some(reports) = self.signature_check.lock().take() {
            self.signatures = reports;
            self.status_dirty = true;
        }
        let events = self.scheduler.drain_events();
        if events.is_empty() {
            return false;
        }

        let (protected_pages, protected_tiles) = self.on_screen();

        let mut any_visual = false;
        let mut search_again = false;
        for ev in events {
            match ev {
                SchedulerEvent::TileReady {
                    key,
                    size,
                    bytes,
                    epoch,
                } => {
                    if epoch < self.translated_since {
                        self.scheduler.recycle_buffer(bytes);
                        continue;
                    }
                    // A tile finished just after the view moved is still good: an edit that
                    // outdates it is reported after it, and marks it stale.
                    if key.rotation == self.rotation {
                        let mut g = self.shared.borrow_mut();
                        let slice_opt = g.renderer.tile_pool.alloc_slice().or_else(|| {
                            let ev = g
                                .cache
                                .trim_to_fraction(0.85, &protected_pages, &protected_tiles);
                            g.release_evicted(ev);
                            g.renderer.tile_pool.alloc_slice()
                        });
                        if let Some(slice) = slice_opt {
                            g.renderer
                                .tile_pool
                                .upload(slice, size.width, size.height, &bytes);
                            let evicted =
                                g.cache.insert_tile(key, slice, size, &protected_tiles);
                            g.release_evicted(evicted);
                            any_visual = true;
                        }
                    }
                    self.scheduler.recycle_buffer(bytes);
                }
                SchedulerEvent::OverviewReady {
                    doc_id,
                    page,
                    size,
                    bytes,
                } => {
                    let mut g = self.shared.borrow_mut();
                    let slice_opt = g.renderer.overview_pool.alloc_slice().or_else(|| {
                        let ev =
                            g.cache
                                .trim_to_fraction(0.8, &protected_pages, &protected_tiles);
                        g.release_evicted(ev);
                        g.renderer.overview_pool.alloc_slice()
                    });
                    if let Some(slice) = slice_opt {
                        g.renderer
                            .overview_pool
                            .upload(slice, size.width, size.height, &bytes);
                        let evicted = g.cache.insert_overview(
                            doc_id,
                            page,
                            slice,
                            size,
                            &protected_pages,
                        );
                        g.release_evicted(evicted);
                        any_visual = true;
                    }
                }
                SchedulerEvent::ThumbnailReady {
                    page, size, bytes, ..
                } => {
                    if let Some(img) = bgra_to_nsimage(size, &bytes) {
                        if page.0 == 0
                            && self.password.is_none()
                            && let Some(png) = png_data(size, &bytes)
                        {
                            recent::save_cover(&self.path, &png);
                        }
                        self.thumbnails.insert(page, img);
                        self.thumbnail_order.push_back(page);
                        while self.thumbnail_order.len() > MAX_THUMBNAIL_CACHE {
                            if let Some(old) = self.thumbnail_order.pop_front() {
                                self.thumbnails.remove(&old);
                            }
                        }
                        self.thumbnails_dirty = true;
                    }
                }
                SchedulerEvent::PreviewReady { visit, size, mut bytes, backing_scale } => {
                    if self.viewport.theme != ReadingTheme::Normal {
                        for p in bytes.as_chunks_mut::<4>().0 {
                            let [r, g, b] = self.viewport.theme.apply([p[2], p[1], p[0]].map(|c| f32::from(c) / 255.0));
                            [p[2], p[1], p[0]] = [r, g, b].map(|c| (c * 255.0) as u8);
                        }
                    }
                    let points = |px: u32| f64::from(px) / f64::from(backing_scale);
                    let shown = objc2_foundation::NSSize::new(points(size.width), points(size.height));
                    self.preview = bgra_to_nsimage(size, &bytes).map(|image| (visit, image, shown));
                }
                SchedulerEvent::TextReady { page, text, .. } => {
                    let is_visible = self
                        .layout
                        .visible_pages(self.viewport.visible_doc_rect())
                        .contains(&page.as_usize());
                    self.pending_text_refresh.remove(&page);
                    if text.from_ocr {
                        self.ocr_pages.insert(page);
                        if !self.ocr_notified {
                            self.ocr_notified = true;
                            self.status_flash =
                                Some("Scanned page detected: live OCR active".to_string());
                            self.status_dirty = true;
                        }
                    } else {
                        self.ocr_pages.remove(&page);
                    }
                    self.search_index.insert_page(page, text);
                    self.text_was_read();
                    self.text_pages_ready.push(page);
                    // Its first heading names the bookmark.
                    self.bookmarks_dirty |= self.bookmarks.contains(&page);
                    if is_visible
                        && (!self.form_has_text.contains(&page)
                            || !self.form_requested.contains(&page))
                    {
                        self.form_requested.insert(page);
                        self.form_has_text.insert(page);
                        let pt = self.search_index.page_text(page).cloned();
                        self.scheduler.submit(SchedulerRequest::ExtractFormLayout {
                            doc_id: self.doc_id,
                            page,
                            page_text: pt,
                        });
                    }
                    if self.outline.is_empty() {
                        self.outline_dirty = true;
                    }
                    search_again |= !self.search_query.is_empty();
                    if self.next_index_page < self.page_count() {
                        self.schedule_background_indexing(2);
                    }
                }
                SchedulerEvent::LinksReady { page, links, .. } => {
                    self.links.insert(page, links);
                }
                SchedulerEvent::MarkupsReady { page, markups, .. } => {
                    let changed = self.markups.get(&page).map_or(&[][..], Vec::as_slice) != markups;
                    if changed {
                        self.markups.insert(page, markups);
                        self.bookmarks_dirty = true;
                        any_visual = true;
                    }
                    self.continue_markup_scan(page);
                }
                SchedulerEvent::ParagraphsReady { page, paragraphs } => {
                    // Not if the page has changed since it was asked for.
                    if let Some(place) = self.paragraphs.get_mut(&page) {
                        *place = Some(Rc::new(paragraphs));
                        self.text_pages_ready.push(page);
                    }
                }
                SchedulerEvent::FormLayoutReady { page, mut layout, .. } => {
                    match layout.scan_px_per_pt {
                        Some(d) => self.scan_resolution.insert(page, d),
                        None => self.scan_resolution.remove(&page),
                    };
                    self.sync_zoom_limit();
                    self.status_dirty = true;
                    let has_acro = layout.has_acro_widgets;
                    layout
                        .filled_rects
                        .extend(self.filled_rects.get(&page).into_iter().flatten());
                    let old = self.form_layouts.remove(&page);
                    let renumber = |slot: Option<(PageIndex, u32)>| match slot {
                        Some((p, id)) if p == page => old
                            .as_ref()
                            .and_then(|o| o.field(id))
                            .and_then(|f| layout.field_at_rect(f.rect))
                            .map(|f| (page, f.id)),
                        other => other,
                    };
                    self.active_inline_field = renumber(self.active_inline_field);
                    self.hovered_field = renumber(self.hovered_field);
                    self.form_layouts.insert(page, layout);
                    self.stale_layouts.remove(&page);
                    if has_acro || matches!(self.edit_tool, EditTool::FormFill | EditTool::Fields) {
                        any_visual = true;
                    }
                }
                SchedulerEvent::MutationApplied(summary) => {
                    // What is read from now on is not what the file says.
                    self.keep_text = None;
                    self.pending_edits = self.pending_edits.saturating_sub(1);
                    self.is_dirty = summary.dirty;
                    self.draft_due = summary.dirty;
                    if !summary.dirty {
                        self.forget_draft();
                    }
                    self.can_undo = summary.can_undo;
                    self.can_redo = summary.can_redo;
                    self.undo_label = summary.undo_label;
                    self.redo_label = summary.redo_label;
                    self.status_flash = Some(summary.label);
                    self.status_dirty = true;

                    match summary.invalidated {
                        InvalidationScope::SinglePage(page) => {
                            self.shared.borrow_mut().cache.mark_stale(self.doc_id, Some(page));
                            self.thumbnails.remove(&page);
                            self.thumbnail_order.retain(|p| *p != page);
                            if page.0 == 0 {
                                self.request_thumbnail(page);
                            }
                            // While filling a form, keep the current layout until its
                            // replacement arrives so Tab and clicks keep working.
                            if !matches!(self.edit_tool, EditTool::FormFill | EditTool::Fields | EditTool::Browse) {
                                self.form_layouts.remove(&page);
                            }
                            self.stale_layouts.insert(page);
                            self.paragraphs.remove(&page);
                            self.shown_areas = None;
                            self.links_requested.remove(&page);
                            self.form_requested.remove(&page);
                            self.form_has_text.remove(&page);
                            self.ocr_pages.remove(&page);
                            self.pending_text_refresh.insert(page);
                            self.request_markups(page);
                            self.thumbnails_dirty = true;
                            self.scheduler.submit(SchedulerRequest::ExtractText {
                                doc_id: self.doc_id,
                                page,
                                priority: JobPriority::VisibleText,
                            });
                        }
                        InvalidationScope::AllPages => {
                            let mut g = self.shared.borrow_mut();
                            if self.page_sizes == summary.page_sizes {
                                g.cache.mark_stale(self.doc_id, None);
                            } else {
                                let evicted = g.cache.remove_document(self.doc_id);
                                g.release_evicted(evicted);
                            }
                            drop(g);

                            self.thumbnails.clear();
                            self.thumbnail_order.clear();
                            self.request_thumbnail(PageIndex::new(0));
                            self.links.clear();
                            self.scan_resolution.clear();
                            self.links_requested.clear();
                            self.form_layouts.clear();
                            self.stale_layouts.clear();
                            self.paragraphs.clear();
                            self.shown_areas = None;
                            self.form_requested.clear();
                            self.form_has_text.clear();
                            self.ocr_pages.clear();
                            self.pending_text_refresh.clear();
                            self.hover_page_pt = None;
                            self.hovered_field = None;
                            self.active_inline_field = None;
                            self.selection = None;

                            // Undo also lands here; positions only go stale if pages changed.
                            if self.page_sizes != summary.page_sizes {
                                self.filled_rects.clear();
                            }
                            self.page_sizes = summary.page_sizes;
                            let count = self.page_sizes.len() as u32;
                            self.metadata.page_count = count;
                            self.layout = LayoutEngine::build_with_rotation(
                                &self.page_sizes,
                                self.viewport.layout_mode,
                                self.rotation,
                                LayoutConfig::default(),
                            );
                            self.search_index = DocumentSearchIndex::new(count);
                            self.next_index_page = 0;
                            self.markups.retain(|p, _| p.0 < count);
                            self.markup_scan = 0;
                            self.request_markups(PageIndex::new(0));
                            self.viewport.clamp_scroll(&self.layout);
                            self.thumbnails_dirty = true;
                            self.outline_dirty = true;
                            self.structure_changed = true;
                        }
                    }

                    let epoch = self.scheduler.bump_epoch();
                    self.schedule_visible_work(epoch);
                    any_visual = true;
                }
                SchedulerEvent::SaveCompleted(outcome) => {
                    if self.is_draft(&outcome.path) {
                        // They may have been saved or undone while this was written.
                        if let (true, Some((_, stamp)), Some(drafts)) =
                            (self.has_changes(), &self.file, crate::drafts::all())
                        {
                            drafts.note(&self.path, *stamp);
                        } else {
                            self.forget_draft();
                        }
                        continue;
                    }
                    if let Some(at) = self.copies.iter().position(|c| c.0 == outcome.path) {
                        (self.copies.swap_remove(at).1)(Ok(()));
                        continue;
                    }
                    if outcome.cleared_dirty {
                        self.is_dirty = false;
                        self.draft_due = false;
                        self.forget_draft();
                        if outcome.path == self.path {
                            self.note_file();
                        } else {
                            self.adopt(outcome.path.clone());
                        }
                        let engine = self.shared.borrow().pdf_engine.clone();
                        crate::library_scan::read_again(engine, outcome.path.clone());
                        self.check_signatures();
                    }
                    let for_signing =
                        self.sign_job.as_ref().is_some_and(|j| j.working_copy.as_ref() == Some(&outcome.path));
                    if for_signing {
                        self.sign_ready = true;
                    } else if let Some(copy) = self.print_copy.as_mut().filter(|c| c.0 == outcome.path) {
                        copy.1 = true;
                    } else {
                        if outcome.reveal_in_finder {
                            self.pending_reveal_path = Some(outcome.path);
                        }
                        self.status_flash = Some(outcome.message);
                    }
                    self.status_dirty = true;
                }
                SchedulerEvent::SaveFailed { path, message } => {
                    if self.is_draft(&path) {
                        tracing::warn!("Could not keep unsaved edits: {message}");
                        continue;
                    }
                    if let Some(at) = self.copies.iter().position(|c| c.0 == path) {
                        (self.copies.swap_remove(at).1)(Err(message));
                        continue;
                    }
                    self.sign_job = None;
                    self.print_copy = None;
                    self.last_error = Some(("The PDF was not saved.", message));
                    self.status_dirty = true;
                }
                SchedulerEvent::MutationFailed(msg) => {
                    self.pending_edits = self.pending_edits.saturating_sub(1);
                    self.sign_job = None;
                    self.print_copy = None;
                    self.last_error = Some(("The change could not be made.", msg));
                    self.markup_scan = 0;
                    self.request_markups(PageIndex::new(0));
                    self.status_dirty = true;
                }
                SchedulerEvent::Error { job: JobKey::Markups(_, page), .. } => {
                    self.continue_markup_scan(page);
                }
                SchedulerEvent::Error { job: JobKey::Text(_, page), .. } => {
                    // Nobody should wait for a page that cannot be read.
                    if !self.search_index.has_page(page) {
                        self.keep_text = None;
                        self.search_index.insert_page(page, oxie_core::PageText::default());
                        self.text_was_read();
                        self.text_pages_ready.push(page);
                    }
                }
                SchedulerEvent::Error { .. } => {}
            }
        }
        if any_visual {
            self.needs_redraw = true;
        }
        if search_again {
            self.recompute_search(false);
            any_visual = true;
        }
        self.search_index.close_old_pages();
        any_visual
    }

    pub fn set_search_query(&mut self, query: &str) {
        self.search_query = query.to_string();
        self.match_page = None;
        if !query.is_empty() {
            self.index_all_pages();
        }
        self.recompute_search(true);
    }

    /// Search for `query`, beginning on `page` rather than at the first match.
    pub fn search_from(&mut self, query: &str, page: PageIndex) {
        self.set_search_query("");
        self.search_query = query.to_string();
        self.match_page = Some(page);
        self.index_all_pages();
        self.recompute_search(false);
    }

    /// Notes in the form the library lists them, once every page has been read.
    pub fn notes_for_library(&self) -> Option<Vec<crate::library_text::Note>> {
        (self.markup_scan >= self.page_count())
            .then(|| self.all_notes().iter().map(|n| n.for_library()).collect())
    }

    /// Read the text of every page that has not been read yet.
    pub fn index_all_pages(&mut self) {
        if self.search_index.is_complete() {
            return;
        }
        self.read_all = true;
        self.scheduler.set_hurry(true);
        let remaining = self.page_count().saturating_sub(self.next_index_page);
        if remaining > 0 {
            self.schedule_background_indexing(remaining);
        }
    }

    pub fn set_search_options(&mut self, options: SearchOptions) {
        self.search_options = options;
        self.recompute_search(true);
    }

    fn recompute_search(&mut self, jump_to_first: bool) {
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.search_error = None;
            self.active_match = None;
            self.search_results_dirty = true;
            self.needs_redraw = true;
            return;
        }
        let res = search_index_detailed(&self.search_index, &self.search_query, self.search_options);
        self.search_matches = res.matches;
        self.search_error = res.error;
        self.search_results_dirty = true;

        if self.search_matches.is_empty() {
            self.active_match = None;
        } else if let Some(page) = self.match_page {
            // The page itself is on screen already, and its words may not have been read yet.
            self.active_match = self.search_matches.iter().position(|m| m.page == page);
            if self.active_match.is_some() {
                self.match_page = None;
                self.reveal_active_match();
            }
        } else if jump_to_first || self.active_match.is_none() {
            self.active_match = Some(0);
            self.reveal_active_match();
        } else if let Some(idx) = self.active_match
            && idx >= self.search_matches.len()
        {
            self.active_match = Some(0);
        }
        self.needs_redraw = true;
    }

    pub fn jump_to_search_match(&mut self, idx: usize) {
        if idx < self.search_matches.len() {
            self.active_match = Some(idx);
            self.reveal_active_match();
            self.bump_and_request();
        }
    }

    pub fn next_search_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let next = self
            .active_match
            .map_or(0, |i| (i + 1) % self.search_matches.len());
        self.jump_to_search_match(next);
    }

    pub fn prev_search_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let len = self.search_matches.len();
        let prev = self.active_match.map_or(0, |i| (i + len - 1) % len);
        self.jump_to_search_match(prev);
    }

    fn reveal_active_match(&mut self) {
        if let Some(idx) = self.active_match
            && let Some(m) = self.search_matches.get(idx)
            && let Some(r) = m.rects.first()
        {
            self.reveal_point(m.page, PagePoint::new(r.x + r.width * 0.5, r.y + r.height * 0.5));
        }
    }

    /// Scroll so that a point on an upright page is in view.
    pub fn reveal_point(&mut self, page: PageIndex, pt: PagePoint) {
        let Some(orig) = self.page_sizes.get(page.as_usize()).copied() else { return };
        let r = rotate_page_rect(PageRect::new(pt.x, pt.y, 0.0, 0.0), orig, self.rotation);
        self.viewport.reveal_page_point(page, PagePoint::new(r.x, r.y), &self.layout);
        self.bump_and_request();
    }

    /// Map a screen point into `(page, unrotated_page_point)`.
    pub fn screen_to_page_point(&self, pt: ViewportPoint) -> Option<(PageIndex, PagePoint)> {
        let doc_pt = self.viewport.screen_to_doc(pt);
        let (page, disp_pt) = self.layout.page_at_point(doc_pt)?;
        if !self.shows_page(page) {
            return None;
        }
        let orig = self.page_sizes.get(page.as_usize()).copied()?;
        Some((page, unrotate_page_point(disp_pt, orig, self.rotation)))
    }

    pub fn link_at_screen(&self, pt: ViewportPoint) -> Option<LinkTarget> {
        let (page, page_pt) = self.screen_to_page_point(pt)?;
        let links = self.links.get(&page)?;
        links
            .iter()
            .find(|l| l.rect.contains(page_pt))
            .map(|l| l.target.clone())
    }

    /// The link within the document at a point on the screen.
    pub fn inner_link_at(&self, pt: ViewportPoint) -> Option<Spot> {
        let (page, at) = self.screen_to_page_point(pt)?;
        let link = self.links.get(&page)?.iter().find(|l| l.rect.contains(at))?;
        match link.target {
            LinkTarget::InternalPage(to, at) => Some(Spot { page, rect: link.rect, to, at }),
            LinkTarget::ExternalUri(_) => None,
        }
    }

    /// Go where a link leads.
    pub fn follow(&mut self, spot: &Spot) {
        // Links to references are often a little off, their words are not.
        let meant = meant_by(spot, &self.page_sizes, |p| self.search_index.page_text(p).cloned());
        let (page, at) = match meant {
            Some((page, area)) => (page, Some(PagePoint::new(area.x, area.y))),
            None => (spot.to, spot.at),
        };
        let layout = self.layout.clone();
        match (at, self.page_sizes.get(page.as_usize())) {
            (Some(at), Some(&size)) => {
                let r = rotate_page_rect(PageRect::new(at.x, at.y, 0.0, 0.0), size, self.rotation);
                self.viewport.follow_to(page, PagePoint::new(r.x, r.y), &layout);
            }
            _ => self.viewport.jump_to_page(page, &layout, true),
        }
        self.bump_and_request();
    }

    /// The first and the last page of the selection, and where on the first it begins.
    pub fn selected_place(&self) -> Option<(PageIndex, PageIndex, Option<PagePoint>)> {
        let ((first, from), (last, _)) = self.selection?.ordered();
        let start = self.search_index.page_text(first).and_then(|t| t.chars.get(from));
        Some((first, last, start.map(|c| PagePoint::new(c.rect.x, c.rect.y))))
    }

    /// What the document is cited as, as far as that is known.
    pub fn reference(&self) -> oxie_core::Reference {
        crate::references::known(&self.path)
            .unwrap_or_else(|| oxie_core::Reference::guess(&self.title, self.metadata.author.as_deref()))
    }

    pub fn selected_clean_text(&self) -> Option<String> {
        self.extract_selection(true)
    }

    pub fn selected_raw_text(&self) -> Option<String> {
        self.extract_selection(false)
    }

    fn extract_selection(&self, clean: bool) -> Option<String> {
        let sel = self.selection?;
        let ((p_start, c_start), (p_end, c_end)) = sel.ordered();
        let mut parts = Vec::new();
        for p in p_start.0..=p_end.0 {
            let page = PageIndex::new(p);
            let Some(text) = self.search_index.page_text(page) else {
                continue;
            };
            let lo = if p == p_start.0 { c_start } else { 0 };
            let hi = if p == p_end.0 { c_end } else { text.chars.len() };
            let piece = if clean {
                text.clean_text(lo, hi)
            } else {
                text.raw_text(lo, hi)
            };
            if !piece.is_empty() {
                parts.push(piece);
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    pub fn select_all_on_active_page(&mut self) {
        let page = self.active_page();
        if let Some(text) = self.search_index.page_text(page)
            && !text.chars.is_empty()
        {
            self.selection = Some(TextSelection::from_span(page, 0, text.chars.len()));
            self.needs_redraw = true;
        }
    }

    pub fn inspector_snapshot(&self) -> InspectorSnapshot {
        let active = self.active_page();
        let page_size = self
            .page_sizes
            .get(active.as_usize())
            .copied()
            .unwrap_or(PageSize::new(612.0, 792.0));
        let eff = self.rotation.rotate_size(page_size);
        let mm_w = (eff.width_pt * 25.4 / 72.0).round() as u32;
        let mm_h = (eff.height_pt * 25.4 / 72.0).round() as u32;
        let paper = paper_size_name(eff).unwrap_or("Custom");
        let active_page_size = format!(
            "{:.0} × {:.0} pt · {mm_w} × {mm_h} mm · {paper}",
            eff.width_pt, eff.height_pt
        );

        let stats = self.shared.borrow().cache.stats();
        let read_mins = self.search_index.estimated_read_minutes();
        let read_time = if read_mins == 0 {
            "N/A".to_string()
        } else {
            format!("~{read_mins} min read")
        };

        let dash = || "None".to_string();
        InspectorSnapshot {
            title: self.metadata.title.clone().unwrap_or_else(dash),
            author: self.metadata.author.clone().unwrap_or_else(dash),
            subject: self.metadata.subject.clone().unwrap_or_else(dash),
            creator: self.metadata.creator.clone().unwrap_or_else(dash),
            producer: self.metadata.producer.clone().unwrap_or_else(dash),
            filename: self
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(dash),
            folder: recent::display_parent(&self.path),
            file_size: format_bytes(self.file_size_bytes),
            page_count: self.page_count(),
            active_page_size,
            rotation: format!("{}°", self.rotation.degrees()),
            indexed_summary: format!(
                "{} / {} pages",
                self.search_index.indexed_count(),
                self.search_index.total_pages()
            ),
            word_count: self.search_index.total_words(),
            read_time,
            detected_headings: self.search_index.detected_outline().len(),
            overview_cache: format!(
                "{} / {} ({} pages)",
                format_bytes(stats.overview_bytes as u64),
                format_bytes(stats.overview_budget as u64),
                stats.overview_count
            ),
            tile_cache: format!(
                "{} / {} ({} tiles)",
                format_bytes(stats.tile_bytes as u64),
                format_bytes(stats.tile_budget as u64),
                stats.tile_count
            ),
        }
    }

    pub fn build_scene(&mut self) -> FrameScene {
        let vp = &self.viewport;
        let vp_doc = vp.visible_doc_rect();
        let visible_range = self.layout.visible_pages(vp_doc);
        let theme = vp.theme;
        let theme_u32 = theme as u32;
        let tile_edge = oxie_core::TILE_SIZE_PX as f32;

        let mut scene = FrameScene {
            viewport_width: vp.viewport_width,
            viewport_height: vp.viewport_height,
            theme,
            ..Default::default()
        };

        let tile_specs = plan_tiles(
            self.doc_id,
            &self.layout,
            vp_doc,
            vp.zoom,
            vp.backing_scale,
            self.rotation,
            0.0,
        );

        let mut g = self.shared.borrow_mut();
        for page_layout in &self.layout.pages()[visible_range.clone()] {
            let screen_rect = vp.doc_rect_to_pixels(page_layout.rect);
            scene.cards.push(PageCard::for_theme(screen_rect, theme));

            if let Some(ov) = g.cache.get_overview(self.doc_id, page_layout.page) {
                scene.overviews.push(TileDraw {
                    rect: screen_rect,
                    uv_rect: [
                        0.0,
                        0.0,
                        ov.size.width as f32 / tile_edge,
                        ov.size.height as f32 / tile_edge,
                    ],
                    slice_index: ov.slice,
                    theme_mode: theme_u32,
                    opacity: 1.0,
                    _pad0: 0.0,
                });
            }
        }

        for spec in &tile_specs {
            if let Some(entry) = g.cache.get_tile(&spec.key) {
                scene.tiles.push(TileDraw {
                    rect: vp.doc_rect_to_pixels(spec.doc_rect),
                    uv_rect: [
                        0.0,
                        0.0,
                        entry.size.width as f32 / tile_edge,
                        entry.size.height as f32 / tile_edge,
                    ],
                    slice_index: entry.slice,
                    theme_mode: theme_u32,
                    opacity: 1.0,
                    _pad0: 0.0,
                });
            }
        }
        drop(g);

        // Notes kept beside the PDF are painted here; those in it are part of the page. Both
        // are underlined when they carry text.
        for page_layout in &self.layout.pages()[visible_range.clone()] {
            let page = page_layout.page;
            let Some(orig) = self.page_sizes.get(page.as_usize()).copied() else {
                continue;
            };
            let translated = self.translated_areas.get(&page);
            for item in self.page_notes(page) {
                // The words they belong to are not there now.
                let covered = |r: &PageRect| {
                    let middle = PagePoint::new(r.x + r.width * 0.5, r.y + r.height * 0.5);
                    translated.is_some_and(|areas| areas.iter().any(|a| a.contains(middle)))
                };
                if item.rects.first().is_some_and(covered) {
                    continue;
                }
                let color = HighlightColor::nearest(item.color);
                if matches!(item.source, NoteRef::Stored(_)) {
                    for r in &item.rects {
                        let rr = rotate_page_rect(*r, orig, self.rotation);
                        push_page_overlay(
                            &mut scene.overlays,
                            vp,
                            page_layout.rect,
                            rr,
                            color.rgba(),
                            2.0,
                        );
                    }
                }
                if !item.note.is_empty()
                    && item.kind != NoteKind::Comment
                    && let Some(first) = item.rects.first()
                {
                    let rr = rotate_page_rect(*first, orig, self.rotation);
                    let marker = PageRect::new(rr.x, rr.bottom(), rr.width, 1.2);
                    push_page_overlay(
                        &mut scene.overlays,
                        vp,
                        page_layout.rect,
                        marker,
                        color.accent_rgba(),
                        1.0,
                    );
                }
            }
        }

        // Search highlights (rotated to match display space).
        let active_idx = self.active_match;
        for (i, m) in self.search_matches.iter().enumerate() {
            let Some(page_layout) = self.layout.page(m.page) else {
                continue;
            };
            if !page_layout.rect.intersects(vp_doc) {
                continue;
            }
            let Some(orig) = self.page_sizes.get(m.page.as_usize()).copied() else {
                continue;
            };
            let color = if active_idx == Some(i) {
                [1.0, 0.52, 0.06, 0.56]
            } else {
                [1.0, 0.88, 0.18, 0.42]
            };
            for r in &m.rects {
                let rr = rotate_page_rect(*r, orig, self.rotation);
                push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, color, 2.0);
            }
        }

        if let Some((page, areas)) = &self.shown_areas
            && let Some(page_layout) = self.layout.page(*page)
            && let Some(orig) = self.page_sizes.get(page.as_usize()).copied()
        {
            for area in areas {
                let rr = rotate_page_rect(*area, orig, self.rotation);
                push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, [0.0, 0.38, 1.0, 0.14], 3.0);
            }
        }

        for mark in &self.redact_marks {
            if let Some(page_layout) = self.layout.page(mark.page)
                && page_layout.rect.intersects(vp_doc)
                && let Some(orig) = self.page_sizes.get(mark.page.as_usize()).copied()
            {
                let rr = rotate_page_rect(mark.rect, orig, self.rotation);
                push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, [0.93, 0.16, 0.14, 0.5], 2.0);
            }
        }

        // Cross-page text selection highlights (previews active edit ink in markup modes).
        if let Some(sel) = self.selection {
            let ((p_start, c_start), (p_end, c_end)) = sel.ordered();
            let color = if self.highlight_mode || self.edit_tool.is_markup_selection() {
                let c = self.active_edit_color;
                [
                    c[0] as f32 / 255.0,
                    c[1] as f32 / 255.0,
                    c[2] as f32 / 255.0,
                    0.34,
                ]
            } else {
                [0.0, 0.38, 1.0, 0.28]
            };
            for p in p_start.0..=p_end.0 {
                let page = PageIndex::new(p);
                let Some(page_layout) = self.layout.page(page) else {
                    continue;
                };
                if !page_layout.rect.intersects(vp_doc) {
                    continue;
                }
                let Some(text) = self.search_index.page_text(page) else {
                    continue;
                };
                let Some(orig) = self.page_sizes.get(page.as_usize()).copied() else {
                    continue;
                };
                let lo = if p == p_start.0 { c_start } else { 0 };
                let hi = if p == p_end.0 { c_end } else { text.chars.len() };
                for r in text.selection_rects(lo, hi) {
                    let rr = rotate_page_rect(r, orig, self.rotation);
                    push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, color, 1.5);
                }
            }
        }

        if self.edit_tool == EditTool::Fields {
            for page_layout in &self.layout.pages()[visible_range.clone()] {
                let page = page_layout.page;
                let (Some(form), Some(orig)) =
                    (self.form_layouts.get(&page), self.page_sizes.get(page.as_usize()).copied())
                else {
                    continue;
                };
                for placed in &form.controls {
                    if self.picked_control == Some((page, placed.annot_index)) {
                        continue;
                    }
                    let rr = rotate_page_rect(placed.control.rect, orig, self.rotation);
                    let [r, g, b] = if placed.control.kind.is_field() { [0.12, 0.50, 1.0] } else { [0.55, 0.34, 0.90] };
                    push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, [r, g, b, 0.14], 2.0);
                    for edge in [
                        PageRect::new(rr.x, rr.y, rr.width, 1.0),
                        PageRect::new(rr.x, rr.y + rr.height - 1.0, rr.width, 1.0),
                        PageRect::new(rr.x, rr.y, 1.0, rr.height),
                        PageRect::new(rr.x + rr.width - 1.0, rr.y, 1.0, rr.height),
                    ] {
                        push_page_overlay(&mut scene.overlays, vp, page_layout.rect, edge, [r, g, b, 0.75], 0.0);
                    }
                }
            }
        }

        // Detected & interactive form field overlays (always shown for AcroWidgets;
        // full table/column/checkbox outlines shown in FormFill mode).
        let show_flat = self.edit_tool == EditTool::FormFill;
        // Fields stay out of the way of the other tools.
        let show_fields = matches!(self.edit_tool, EditTool::FormFill | EditTool::Browse);
        let form_ink = self.form_ink_color();
        let preview_ink = [
            form_ink[0] as f32 / 255.0,
            form_ink[1] as f32 / 255.0,
            form_ink[2] as f32 / 255.0,
            0.55,
        ];
        let mut drew_box_preview = false;
        for page_layout in &self.layout.pages()[visible_range.clone()] {
            let page = page_layout.page;
            let Some(form) = self.form_layouts.get(&page).filter(|_| show_fields) else {
                continue;
            };
            let Some(orig) = self.page_sizes.get(page.as_usize()).copied() else {
                continue;
            };
            for field in &form.fields {
                let is_active = self.active_inline_field == Some((page, field.id));
                let is_hovered = self.hovered_field == Some((page, field.id));
                // While reading, a blank shows itself only under the pointer.
                if !form.is_fillable(field, show_flat || is_active || is_hovered) {
                    continue;
                }
                let is_cb = field.kind.is_checkbox_like();
                let is_radio = field.kind.is_radio();
                let is_checked = field.kind.is_checked();
                let rr = rotate_page_rect(field.rect, orig, self.rotation);

                let (fill, border, bw) = if is_active {
                    ([0.0, 0.38, 1.0, 0.08], [0.0, 0.38, 1.0, 0.95], 1.8)
                } else if is_hovered {
                    ([0.0, 0.38, 1.0, 0.16], [0.0, 0.38, 1.0, 0.90], 1.6)
                } else if is_cb && is_checked {
                    ([0.10, 0.68, 0.36, 0.10], [0.10, 0.68, 0.36, 0.78], 1.1)
                } else if field.is_acro() || is_cb {
                    ([0.12, 0.50, 1.0, 0.13], [0.12, 0.50, 1.0, 0.58], 1.0)
                } else {
                    ([0.08, 0.62, 0.48, 0.07], [0.08, 0.62, 0.48, 0.40], 0.85)
                };

                if let oxie_core::FormFieldKind::CombField { ref cell_rects, .. } = field.kind {
                    for cr in cell_rects {
                        let srr = rotate_page_rect(*cr, orig, self.rotation);
                        push_page_overlay(&mut scene.overlays, vp, page_layout.rect, srr, fill, 1.5);
                        for edge in [
                            PageRect::new(srr.x, srr.y, srr.width, bw),
                            PageRect::new(srr.x, srr.y + srr.height - bw, srr.width, bw),
                            PageRect::new(srr.x, srr.y, bw, srr.height),
                            PageRect::new(srr.x + srr.width - bw, srr.y, bw, srr.height),
                        ] {
                            push_page_overlay(&mut scene.overlays, vp, page_layout.rect, edge, border, 0.0);
                        }
                    }
                } else {
                    let radius = if is_radio { rr.width.min(rr.height) * 0.5 } else { 2.0 };
                    push_page_overlay(&mut scene.overlays, vp, page_layout.rect, rr, fill, radius);
                    // Crisp 4-edge outline so column boundaries stay sharp.
                    for edge in [
                        PageRect::new(rr.x, rr.y, rr.width, bw),
                        PageRect::new(rr.x, rr.y + rr.height - bw, rr.width, bw),
                        PageRect::new(rr.x, rr.y, bw, rr.height),
                        PageRect::new(rr.x + rr.width - bw, rr.y, bw, rr.height),
                    ] {
                        push_page_overlay(&mut scene.overlays, vp, page_layout.rect, edge, border, 0.0);
                    }
                }

                // Live ghost mark preview inside hovered checkbox/radio.
                if is_hovered && is_cb {
                    let style = self.form_mode.check_style().or(if is_checked {
                        None
                    } else if is_radio {
                        Some(oxie_core::CheckStyle::Dot)
                    } else {
                        Some(oxie_core::CheckStyle::Check)
                    });
                    if let Some(st) = style {
                        push_mark_preview(&mut scene.overlays, vp, page_layout.rect, rr, st, preview_ink);
                        drew_box_preview = true;
                    }
                }
            }
        }

        // Freehand stamp ghost preview at cursor in Tick / Cross / Dot modes.
        if show_flat
            && !drew_box_preview
            && let Some(style) = self.form_mode.check_style()
            && let Some((page, ppt)) = self.hover_page_pt
            && let Some(page_layout) = self.layout.page(page)
            && let Some(orig) = self.page_sizes.get(page.as_usize()).copied()
        {
            let ghost_page_rect = PageRect::new(ppt.x - 7.0, ppt.y - 7.0, 14.0, 14.0);
            let rr = rotate_page_rect(ghost_page_rect, orig, self.rotation);
            push_mark_preview(&mut scene.overlays, vp, page_layout.rect, rr, style, preview_ink);
        }

        // Reading Ruler focus band (zero-cost Metal overlay).
        if self.reading_ruler
            && let Some(cy) = self.cursor_y_screen
        {
            let band_h = 34.0;
            let top_h = (cy - band_h * 0.5).max(0.0);
            let bot_y = cy + band_h * 0.5;
            let bot_h = (vp.viewport_height - bot_y).max(0.0);
            let dim = match theme {
                ReadingTheme::SmartDark | ReadingTheme::HighContrast => [0.0, 0.0, 0.0, 0.42],
                _ => [0.05, 0.08, 0.14, 0.16],
            };
            if top_h > 0.0 {
                scene
                    .overlays
                    .push(OverlayQuad::new([0.0, 0.0, vp.viewport_width, top_h], dim, 0.0));
            }
            if bot_h > 0.0 {
                scene.overlays.push(OverlayQuad::new(
                    [0.0, bot_y, vp.viewport_width, bot_h],
                    dim,
                    0.0,
                ));
            }
            // Subtle crisp guideline borders for the focus strip.
            let line_col = [0.0, 0.38, 1.0, 0.35];
            scene.overlays.push(OverlayQuad::new(
                [0.0, top_h, vp.viewport_width, 1.0],
                line_col,
                0.0,
            ));
            scene.overlays.push(OverlayQuad::new(
                [0.0, bot_y, vp.viewport_width, 1.0],
                line_col,
                0.0,
            ));
        }

        scene
    }
}

impl Drop for DocumentTabState {
    fn drop(&mut self) {
        self.save_reading_state();
        let mut g = self.shared.borrow_mut();
        let evicted = g.cache.remove_document(self.doc_id);
        g.release_evicted(evicted);
    }
}

pub type TabStateRc = Rc<RefCell<DocumentTabState>>;

fn push_mark_preview(
    out: &mut Vec<OverlayQuad>,
    vp: &ViewportState,
    page_doc_rect: oxie_core::DocRect,
    rr: PageRect,
    style: oxie_core::CheckStyle,
    color: [f32; 4],
) {
    let draw_seg = |out: &mut Vec<OverlayQuad>, x1: f32, y1: f32, x2: f32, y2: f32, thick: f32| {
        let len = (x2 - x1).hypot(y2 - y1);
        let steps = (len / (thick * 0.45).max(0.6)).ceil().max(1.0) as usize;
        let half = thick * 0.5;
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let px = x1 + (x2 - x1) * t;
            let py = y1 + (y2 - y1) * t;
            push_page_overlay(
                out,
                vp,
                page_doc_rect,
                PageRect::new(px - half, py - half, thick, thick),
                color,
                half,
            );
        }
    };
    let w = rr.width;
    let h = rr.height;
    let stroke = (w.min(h) * 0.16).clamp(1.2, 2.8);
    match style {
        oxie_core::CheckStyle::Check => {
            // Top-down coordinates: y increases downward.
            draw_seg(out, rr.x + w * 0.16, rr.y + h * 0.52, rr.x + w * 0.40, rr.y + h * 0.78, stroke);
            draw_seg(out, rr.x + w * 0.40, rr.y + h * 0.78, rr.x + w * 0.84, rr.y + h * 0.22, stroke);
        }
        oxie_core::CheckStyle::Cross => {
            draw_seg(out, rr.x + w * 0.20, rr.y + h * 0.20, rr.x + w * 0.80, rr.y + h * 0.80, stroke);
            draw_seg(out, rr.x + w * 0.20, rr.y + h * 0.80, rr.x + w * 0.80, rr.y + h * 0.20, stroke);
        }
        oxie_core::CheckStyle::Dot => {
            let diam = (w.min(h) * 0.54).max(4.0);
            let rx = rr.x + (w - diam) * 0.5;
            let ry = rr.y + (h - diam) * 0.5;
            push_page_overlay(
                out,
                vp,
                page_doc_rect,
                PageRect::new(rx, ry, diam, diam),
                color,
                diam * 0.5,
            );
        }
    }
}

fn push_page_overlay(
    out: &mut Vec<OverlayQuad>,
    vp: &ViewportState,
    page_doc_rect: oxie_core::DocRect,
    r: PageRect,
    color: [f32; 4],
    corner_radius: f32,
) {
    let screen = vp.doc_rect_to_screen(oxie_core::DocRect::new(
        page_doc_rect.x + r.x,
        page_doc_rect.y + r.y,
        r.width,
        r.height,
    ));
    out.push(OverlayQuad::new(screen, color, corner_radius));
}

fn png_data(size: PixelSize, bgra: &[u8]) -> Option<Vec<u8>> {
    let png = unsafe {
        bitmap(size, bgra)?.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

pub(crate) fn jpeg_data(size: PixelSize, bgra: &[u8]) -> Option<Vec<u8>> {
    let jpeg = unsafe {
        bitmap(size, bgra)?.representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new())
    }?;
    Some(jpeg.to_vec())
}

fn bitmap(size: PixelSize, bgra: &[u8]) -> Option<Retained<NSBitmapImageRep>> {
    let w = size.width as usize;
    let h = size.height as usize;
    let expected = w * h * 4;
    if w == 0 || h == 0 || bgra.len() < expected {
        return None;
    }

    let mut rgba = vec![0u8; expected];
    let (src_px, _) = bgra[..expected].as_chunks::<4>();
    let (dst_px, _) = rgba.as_chunks_mut::<4>();
    for (src, dst) in src_px.iter().zip(dst_px.iter_mut()) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w as isize,
            h as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (w * 4) as isize,
            32,
        )
    }?;
    let dst_ptr = rep.bitmapData();
    if dst_ptr.is_null() {
        return None;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), dst_ptr, expected);
    }
    Some(rep)
}

pub(crate) fn bgra_to_nsimage(size: PixelSize, bgra: &[u8]) -> Option<Retained<NSImage>> {
    let rep = bitmap(size, bgra)?;
    let img = NSImage::initWithSize(
        NSImage::alloc(),
        NSSize::new(f64::from(size.width) / 2.0, f64::from(size.height) / 2.0),
    );
    img.addRepresentation(&rep);
    Some(img)
}

/// The title stored in the PDF, or else the name of the file.
fn original_title(meta: &DocumentMetadata, path: &Path) -> String {
    meta.title.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| {
        path.file_name().map_or_else(|| "Untitled.pdf".to_string(), |n| n.to_string_lossy().to_string())
    })
}
