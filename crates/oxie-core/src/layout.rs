use std::ops::Range;

use crate::document::{LayoutMode, PageIndex, PageRotation, PageSize};
use crate::geometry::{DocPoint, DocRect, PagePoint};

/// Positioned page inside the virtual document canvas at zoom = 1.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLayout {
    pub page: PageIndex,
    pub size_pt: PageSize,
    pub rect: DocRect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    pub page_gap_pt: f32,
    pub spread_gutter_pt: f32,
    pub canvas_margin_pt: f32,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            // The same all around, so that pages read as one even strip.
            page_gap_pt: 10.0,
            spread_gutter_pt: 10.0,
            canvas_margin_pt: 10.0,
        }
    }
}

/// Precomputed layout of all pages in the virtual document canvas.
/// Uses binary search over monotonic vertical row bounds for O(log N) visibility queries.
#[derive(Debug, Clone)]
pub struct LayoutEngine {
    mode: LayoutMode,
    config: LayoutConfig,
    pages: Vec<PageLayout>,
    row_bottoms: Vec<f32>,
    total_width: f32,
    total_height: f32,
}

impl LayoutEngine {
    pub fn build(page_sizes: &[PageSize], mode: LayoutMode, config: LayoutConfig) -> Self {
        Self::build_with_rotation(page_sizes, mode, PageRotation::Deg0, config)
    }

    pub fn build_with_rotation(
        page_sizes: &[PageSize],
        mode: LayoutMode,
        rotation: PageRotation,
        config: LayoutConfig,
    ) -> Self {
        let rotated: Vec<PageSize> = page_sizes
            .iter()
            .map(|&s| rotation.rotate_size(s))
            .collect();
        let page_sizes = rotated.as_slice();
        let mut pages = Vec::with_capacity(page_sizes.len());
        let mut row_bottoms = Vec::with_capacity(page_sizes.len());

        let max_single_w = page_sizes
            .iter()
            .map(|s| s.width_pt)
            .fold(0.0_f32, f32::max);

        let mut total_width = max_single_w + config.canvas_margin_pt * 2.0;

        // First compute spread width for two-page modes so single cover / trailing pages center nicely.
        if matches!(mode, LayoutMode::TwoPageSpread | LayoutMode::TwoPageCover) {
            let mut idx = 0usize;
            if mode == LayoutMode::TwoPageCover && !page_sizes.is_empty() {
                total_width = total_width.max(page_sizes[0].width_pt + config.canvas_margin_pt * 2.0);
                idx = 1;
            }
            while idx < page_sizes.len() {
                let left = page_sizes[idx];
                let w = if idx + 1 < page_sizes.len() {
                    left.width_pt + config.spread_gutter_pt + page_sizes[idx + 1].width_pt
                } else {
                    left.width_pt
                };
                total_width = total_width.max(w + config.canvas_margin_pt * 2.0);
                idx += 2;
            }
        }

        let mut y = config.canvas_margin_pt;

        match mode {
            LayoutMode::ContinuousSingle | LayoutMode::SinglePage => {
                for (i, &size) in page_sizes.iter().enumerate() {
                    let x = (total_width - size.width_pt) * 0.5;
                    let rect = DocRect::new(x, y, size.width_pt, size.height_pt);
                    pages.push(PageLayout {
                        page: PageIndex::new(i as u32),
                        size_pt: size,
                        rect,
                    });
                    y += size.height_pt;
                    row_bottoms.push(y);
                    if i + 1 < page_sizes.len() {
                        y += config.page_gap_pt;
                    }
                }
            }
            LayoutMode::TwoPageSpread | LayoutMode::TwoPageCover => {
                let mut i = 0usize;
                if mode == LayoutMode::TwoPageCover && !page_sizes.is_empty() {
                    let size = page_sizes[0];
                    let x = (total_width - size.width_pt) * 0.5;
                    let rect = DocRect::new(x, y, size.width_pt, size.height_pt);
                    pages.push(PageLayout {
                        page: PageIndex::new(0),
                        size_pt: size,
                        rect,
                    });
                    y += size.height_pt;
                    row_bottoms.push(y);
                    i = 1;
                    if i < page_sizes.len() {
                        y += config.page_gap_pt;
                    }
                }

                while i < page_sizes.len() {
                    let left = page_sizes[i];
                    if i + 1 < page_sizes.len() {
                        let right = page_sizes[i + 1];
                        let row_w = left.width_pt + config.spread_gutter_pt + right.width_pt;
                        let row_h = left.height_pt.max(right.height_pt);
                        let start_x = (total_width - row_w) * 0.5;
                        let left_y = y + (row_h - left.height_pt) * 0.5;
                        let right_y = y + (row_h - right.height_pt) * 0.5;
                        pages.push(PageLayout {
                            page: PageIndex::new(i as u32),
                            size_pt: left,
                            rect: DocRect::new(start_x, left_y, left.width_pt, left.height_pt),
                        });
                        pages.push(PageLayout {
                            page: PageIndex::new((i + 1) as u32),
                            size_pt: right,
                            rect: DocRect::new(
                                start_x + left.width_pt + config.spread_gutter_pt,
                                right_y,
                                right.width_pt,
                                right.height_pt,
                            ),
                        });
                        let bottom = y + row_h;
                        row_bottoms.push(bottom);
                        row_bottoms.push(bottom);
                        y = bottom;
                        i += 2;
                    } else {
                        let x = (total_width - left.width_pt) * 0.5;
                        pages.push(PageLayout {
                            page: PageIndex::new(i as u32),
                            size_pt: left,
                            rect: DocRect::new(x, y, left.width_pt, left.height_pt),
                        });
                        let bottom = y + left.height_pt;
                        row_bottoms.push(bottom);
                        y = bottom;
                        i += 1;
                    }
                    if i < page_sizes.len() {
                        y += config.page_gap_pt;
                    }
                }
            }
        }

        let total_height = if pages.is_empty() {
            0.0
        } else {
            y + config.canvas_margin_pt
        };

        Self {
            mode,
            config,
            pages,
            row_bottoms,
            total_width,
            total_height,
        }
    }

    pub fn mode(&self) -> LayoutMode {
        self.mode
    }

    pub fn config(&self) -> LayoutConfig {
        self.config
    }

    pub fn pages(&self) -> &[PageLayout] {
        &self.pages
    }

    pub fn page(&self, page: PageIndex) -> Option<&PageLayout> {
        self.pages.get(page.as_usize())
    }

    /// The pages laid out side by side with `page`, itself included.
    pub fn row(&self, page: PageIndex) -> Range<usize> {
        let Some(&bottom) = self.row_bottoms.get(page.as_usize()) else {
            return 0..0;
        };
        let start = self.row_bottoms.partition_point(|&rb| rb < bottom);
        let end = self.row_bottoms.partition_point(|&rb| rb <= bottom);
        start..end
    }

    /// First page of the row after or before the one holding `page`.
    pub fn adjacent_row(&self, page: PageIndex, forward: bool) -> Option<PageIndex> {
        let row = self.row(page);
        let target = if forward {
            Some(row.end).filter(|&p| p < self.pages.len())?
        } else {
            self.row(PageIndex::new(row.start.checked_sub(1)? as u32)).start
        };
        Some(PageIndex::new(target as u32))
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn total_width(&self) -> f32 {
        self.total_width
    }

    pub fn total_height(&self) -> f32 {
        self.total_height
    }

    /// Return the index range of pages whose row vertically intersects `viewport_doc`.
    /// Runs in O(log N) time.
    pub fn visible_pages(&self, viewport_doc: DocRect) -> Range<usize> {
        if self.pages.is_empty() {
            return 0..0;
        }
        if self.mode == LayoutMode::SinglePage {
            // Only the page at the centre is shown; the viewport never scrolls between two.
            let center = viewport_doc.y + viewport_doc.height * 0.5 - self.config.page_gap_pt * 0.5;
            let page = self.row_bottoms.partition_point(|&rb| rb < center);
            let page = page.min(self.pages.len() - 1);
            return page..page + 1;
        }
        let top = viewport_doc.y;
        let bottom = viewport_doc.bottom();

        // First page whose row bottom is >= top.
        let start = self.row_bottoms.partition_point(|&rb| rb < top);
        if start >= self.pages.len() {
            return self.pages.len()..self.pages.len();
        }

        // First page whose top is > bottom (for spreads, we include the whole row).
        let mut end = start;
        // Binary search on page tops works within a row tolerance; advance conservatively.
        let approx_end = self.pages[start..].partition_point(|p| p.rect.y <= bottom) + start;
        end = approx_end.max(end);
        // Ensure spread sibling sharing the same row bottom is included.
        while end < self.pages.len() && end > 0 && self.row_bottoms[end] == self.row_bottoms[end - 1]
        {
            end += 1;
        }
        start..end.min(self.pages.len())
    }

    /// Find the page containing `doc_pt` and convert it into top-down page coordinates.
    pub fn page_at_point(&self, doc_pt: DocPoint) -> Option<(PageIndex, PagePoint)> {
        let range = self.visible_pages(DocRect::new(doc_pt.x, doc_pt.y, 0.0, 0.0));
        for layout in &self.pages[range] {
            if layout.rect.contains(doc_pt) {
                return Some((
                    layout.page,
                    PagePoint::new(doc_pt.x - layout.rect.x, doc_pt.y - layout.rect.y),
                ));
            }
        }
        None
    }

    /// Return the page closest to the vertical center of `viewport_doc`.
    pub fn active_page(&self, viewport_doc: DocRect) -> Option<PageIndex> {
        let center_y = viewport_doc.y + viewport_doc.height * 0.5;
        let range = self.visible_pages(viewport_doc);
        if range.is_empty() {
            return self.pages.first().map(|p| p.page);
        }
        let mut best: Option<(PageIndex, f32)> = None;
        for layout in &self.pages[range] {
            let mid_y = layout.rect.y + layout.rect.height * 0.5;
            let dist = (mid_y - center_y).abs();
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((layout.page, dist));
            }
        }
        best.map(|(p, _)| p)
    }
}
