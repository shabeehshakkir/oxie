use crate::document::{DocumentId, PageIndex, PageRotation};
use crate::geometry::{DocRect, PageRect, PixelSize, TileCoord};
use crate::layout::LayoutEngine;

/// Fixed tile edge size in device pixels. Matches GPU `texture2d_array` slice dimensions.
pub const TILE_SIZE_PX: u32 = 512;

/// Quarter-octave quantized zoom bucket. Effective render scale is `2^(step / 4)`.
/// Smooth pinch-zoom keeps reusing cached tiles until crossing a bucket boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ZoomBucket(pub i16);

impl ZoomBucket {
    pub const MIN_STEP: i16 = -8; // 0.25x
    pub const MAX_STEP: i16 = 24; // 64.0x

    pub fn from_scale(scale_px_per_pt: f32) -> Self {
        let clamped = scale_px_per_pt.clamp(0.25, 64.0);
        // Round slightly upward (ceil - 0.15) so text stays crisp rather than blurry.
        let step = (clamped.log2() * 4.0).round() as i16;
        Self(step.clamp(Self::MIN_STEP, Self::MAX_STEP))
    }

    pub fn scale(self) -> f32 {
        (self.0 as f32 / 4.0).exp2()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub doc_id: DocumentId,
    pub page: PageIndex,
    pub zoom_bucket: ZoomBucket,
    pub rotation: PageRotation,
    pub coord: TileCoord,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleTileSpec {
    pub key: TileKey,
    /// Area covered by this tile in virtual document canvas space (zoom=1.0).
    pub doc_rect: DocRect,
    /// Area covered by this tile in top-down page space (72 DPI).
    pub page_clip_pt: PageRect,
    /// Clamped pixel dimensions of the rendered region (<= TILE_SIZE_PX on each edge).
    pub pixel_size: PixelSize,
    /// Top-left pixel offset of this tile inside the full scaled page image.
    pub tile_origin_px: (f32, f32),
    /// True if tile intersects the active viewport; false if part of prefetch ring.
    pub is_visible: bool,
}

/// Plan visible and prefetch tiles for the current viewport.
/// Visible tiles are returned first, ordered near viewport center outward.
pub fn plan_tiles(
    doc_id: DocumentId,
    layout: &LayoutEngine,
    viewport_doc: DocRect,
    zoom: f32,
    backing_scale: f32,
    rotation: PageRotation,
    prefetch_screens: f32,
) -> Vec<VisibleTileSpec> {
    let effective_scale = (zoom * backing_scale).clamp(0.25, 64.0);
    let bucket = ZoomBucket::from_scale(effective_scale);
    let tile_scale = bucket.scale();
    let tile_span_pt = TILE_SIZE_PX as f32 / tile_scale;

    let prefetch_pad_y = viewport_doc.height * prefetch_screens.max(0.0);
    let prefetch_doc = DocRect::new(
        viewport_doc.x,
        (viewport_doc.y - prefetch_pad_y).max(0.0),
        viewport_doc.width,
        viewport_doc.height + prefetch_pad_y * 2.0,
    );

    let center_x = viewport_doc.x + viewport_doc.width * 0.5;
    let center_y = viewport_doc.y + viewport_doc.height * 0.5;

    let mut visible = Vec::new();
    let mut prefetch = Vec::new();

    let page_range = if layout.mode() == crate::LayoutMode::SinglePage {
        layout.visible_pages(viewport_doc)
    } else {
        layout.visible_pages(prefetch_doc)
    };
    for page_layout in &layout.pages()[page_range] {
        let Some(page_prefetch) = page_layout.rect.intersection(prefetch_doc) else {
            continue;
        };

        let page_w_px = (page_layout.size_pt.width_pt * tile_scale).ceil().max(1.0) as u32;
        let page_h_px = (page_layout.size_pt.height_pt * tile_scale).ceil().max(1.0) as u32;
        let max_cols = page_w_px.div_ceil(TILE_SIZE_PX);
        let max_rows = page_h_px.div_ceil(TILE_SIZE_PX);

        let local_left = (page_prefetch.x - page_layout.rect.x).max(0.0);
        let local_top = (page_prefetch.y - page_layout.rect.y).max(0.0);
        let local_right = (page_prefetch.right() - page_layout.rect.x).min(page_layout.size_pt.width_pt);
        let local_bottom = (page_prefetch.bottom() - page_layout.rect.y).min(page_layout.size_pt.height_pt);

        let col_start = (local_left / tile_span_pt).floor().max(0.0) as u32;
        let col_end = ((local_right / tile_span_pt).ceil().max(0.0) as u32).min(max_cols);
        let row_start = (local_top / tile_span_pt).floor().max(0.0) as u32;
        let row_end = ((local_bottom / tile_span_pt).ceil().max(0.0) as u32).min(max_rows);

        for row in row_start..row_end {
            for col in col_start..col_end {
                let origin_x_px = col * TILE_SIZE_PX;
                let origin_y_px = row * TILE_SIZE_PX;
                let w_px = (page_w_px - origin_x_px).min(TILE_SIZE_PX);
                let h_px = (page_h_px - origin_y_px).min(TILE_SIZE_PX);
                if w_px == 0 || h_px == 0 {
                    continue;
                }

                let clip_x_pt = origin_x_px as f32 / tile_scale;
                let clip_y_pt = origin_y_px as f32 / tile_scale;
                let clip_w_pt = w_px as f32 / tile_scale;
                let clip_h_pt = h_px as f32 / tile_scale;

                let doc_rect = DocRect::new(
                    page_layout.rect.x + clip_x_pt,
                    page_layout.rect.y + clip_y_pt,
                    clip_w_pt,
                    clip_h_pt,
                );
                let is_visible = doc_rect.intersects(viewport_doc);

                let spec = VisibleTileSpec {
                    key: TileKey {
                        doc_id,
                        page: page_layout.page,
                        zoom_bucket: bucket,
                        rotation,
                        coord: TileCoord::new(col, row),
                    },
                    doc_rect,
                    page_clip_pt: PageRect::new(clip_x_pt, clip_y_pt, clip_w_pt, clip_h_pt),
                    pixel_size: PixelSize::new(w_px, h_px),
                    tile_origin_px: (origin_x_px as f32, origin_y_px as f32),
                    is_visible,
                };

                if is_visible {
                    visible.push(spec);
                } else {
                    prefetch.push(spec);
                }
            }
        }
    }

    let dist_sq = |s: &VisibleTileSpec| -> f32 {
        let cx = s.doc_rect.x + s.doc_rect.width * 0.5;
        let cy = s.doc_rect.y + s.doc_rect.height * 0.5;
        (cx - center_x).powi(2) + (cy - center_y).powi(2)
    };
    visible.sort_by(|a, b| dist_sq(a).total_cmp(&dist_sq(b)));
    prefetch.sort_by(|a, b| dist_sq(a).total_cmp(&dist_sq(b)));
    visible.extend(prefetch);
    visible
}
