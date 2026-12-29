pub mod annotations;
pub mod document;
pub mod engine;
pub mod fill_text;
pub mod form;
pub mod geometry;
pub mod layout;
pub mod shape;
pub mod signature;
pub mod stroke;
pub mod text_structure;
pub mod tiling;
pub mod viewport;

pub use annotations::{AnnotationStore, HighlightColor, NoteKind, PageMarkup, StudyAnnotation};

pub use document::{
    DocumentId, DocumentMetadata, LayoutMode, LinkTarget, OutlineItem, PageIndex, PageInfo,
    PageLink, PageRotation, PageSize, PageText, ReadingTheme, TextChar, coalesce_line_rects,
    paper_size_name, rotate_page_rect, unrotate_page_point,
};
pub use engine::{
    DocumentCommand, DocumentMutator, EngineError, InvalidationScope, MarkupKind, MutationSummary,
    PdfDocumentSession, PdfEngine, RenderOutcome, SaveMode, SaveOutcome, TileRenderRequest,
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
