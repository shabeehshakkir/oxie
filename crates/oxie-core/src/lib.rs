pub mod annotations;
pub mod citation;
pub mod cited;
pub mod preview;
pub mod control;
pub mod crop;
pub mod diff;
pub mod design;
pub mod design_check;
pub mod design_table;
pub mod document;
pub mod docx;
pub mod engine;
pub mod fill_text;
pub mod form;
pub mod geometry;
pub mod layout;
pub mod mark;
pub mod notes_export;
pub mod page_range;
pub mod redact;
pub mod shape;
pub mod signature;
pub mod stroke;
pub mod table_export;
pub mod text_structure;
pub mod tiling;
pub mod viewport;

pub use annotations::{AnnotationStore, HighlightColor, NoteKind, PageMarkup, StudyAnnotation};
pub use citation::{CitationStyle, RefKind, Reference};
pub use control::{
    Control, ControlAction, ControlKind, PlacedControl, control_for_blank, label_beside, resized_control, web_address,
};
pub use crop::{
    AutoCropMode, PageMargins, compute_move_pages_dest, detect_content_bounds_bgra,
    parse_margin_spec, split_groups_from_dividers, union_content_bounds, unrotate_page_rect,
};
pub use diff::{
    DiffOpKind, DiffSpan, DocumentDiff, PageDiff, compute_pixel_diff_bgra, diff_documents,
    diff_page_texts,
};
pub use redact::{
    EncryptOptions, RedactionMatch, RedactionRegion, ScrubOptions, ScrubReport,
    find_redaction_matches, find_text_redaction_rects,
    rects_intersect,
};
pub use table_export::{
    ExtractedTable, TableFormat, extract_table_at_point, extract_tables_from_layout, format_table,
};

pub use document::{
    DocumentId, DocumentMetadata, LayoutMode, LinkTarget, OutlineItem, PageIndex, PageInfo,
    PageLink, PageRotation, PageSize, PageText, ReadingTheme, TextChar, coalesce_line_rects,
    paper_size_name, rotate_page_rect, unrotate_page_point,
};
pub use docx::{DocxPageInput, build_docx, build_plain_text};
pub use engine::{
    DocumentCommand, DocumentMutator, EngineError, ImagePageData, InvalidationScope, MarkupKind,
    MutationSummary, OcrMode, PageReading, PdfDocumentSession, PdfEngine, RenderOutcome, SaveMode, SaveOutcome,
    TileRenderRequest,
};
pub use fill_text::{
    FREE_LINE_CENTER, free_text_height, resize_free_rect,
    BASELINE_DROP, FILL_INSET_PT, FILL_LINE_HEIGHT, FittedText, comb_characters, comb_font_size,
    fit_text,
};
pub use form::{
    CheckStyle, FormField, FormFieldKind, FormFieldSource, PageFormLayout, VectorBox,
    TypedNote, VectorSegment, analyze_page_form,
};
pub use geometry::{
    DocPoint, DocRect, PagePoint, PageRect, PdfPoint, PdfRect, PixelSize, TileCoord, ViewportPoint,
    ViewportRect, page_to_pdf_point, page_to_pdf_rect, pdf_to_page_point, pdf_to_page_rect,
};
pub use layout::{LayoutConfig, LayoutEngine, PageLayout};
pub use mark::{MarkStyle, highlight_ink};
pub use notes_export::{ExportedNote, NotesSection, notes_to_docx, notes_to_markdown};
pub use page_range::{parse_page_ranges, parse_split_groups, split_every_n};
pub use shape::{Shape, ShapeFill, ShapeKind, ShapeStyle, evened};
pub use signature::{
    InkLayer, PageFrame, PathSeg, PlacedSignature, SignatureArt, signature_spot, turned, turned_bounds,
};
pub use stroke::{smooth_stroke, stroke_curve};
pub use text_structure::{
    BlockKind, PageStructure, TextBlock, TextLine, expand_ligature, format_clean_range,
    normalize_quote,
};
pub use tiling::{TILE_SIZE_PX, TileKey, VisibleTileSpec, ZoomBucket, plan_tiles};
pub use viewport::{PageTurner, ScrollPhase, ViewportState};
