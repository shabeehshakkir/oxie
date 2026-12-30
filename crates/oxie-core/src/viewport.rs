use crate::document::{LayoutMode, PageIndex, PageRotation, ReadingTheme};
use crate::geometry::{DocPoint, DocRect, PagePoint, ViewportPoint};
use crate::layout::LayoutEngine;

pub const MIN_ZOOM: f32 = 0.1;
/// Text and drawings stay sharp at any size; past this there is nothing more to see.
pub const MAX_ZOOM: f32 = 16.0;
/// Zoom that any page can reach, however coarse.
const MAX_ZOOM_FLOOR: f32 = 4.0;

/// What the zoom follows when the window changes size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Fit {
    #[default]
    None,
    Width,
    Page,
}

/// Tracks camera position, zoom, backing scale, display modes, and page jump history.
#[derive(Debug, Clone)]
pub struct ViewportState {
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub zoom: f32,
    pub backing_scale: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// Top inset (logical points) letting content rest below a translucent toolbar
    /// and glide underneath it while scrolling.
    pub top_inset_pt: f32,
    /// Bottom inset (logical points) letting the last page clear a floating bottom HUD.
    pub bottom_inset_pt: f32,
    pub layout_mode: LayoutMode,
    pub theme: ReadingTheme,
    pub rotation: PageRotation,
    /// Largest useful zoom for the page being read; see `set_image_resolution`.
    max_zoom: f32,
    fit: Fit,
    /// The page last jumped to or clicked: the one shown in `LayoutMode::SinglePage`,
    /// and the one meant when two pages share a row.
    current_page: PageIndex,
    /// Pages with how far down on them the view began, in points.
    back_stack: Vec<(PageIndex, f32)>,
    forward_stack: Vec<(PageIndex, f32)>,
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            scroll_x: 0.0,
            scroll_y: 0.0,
            zoom: 1.0,
            backing_scale: 2.0,
            viewport_width: 1024.0,
            viewport_height: 768.0,
            top_inset_pt: 0.0,
            bottom_inset_pt: 0.0,
            layout_mode: LayoutMode::ContinuousSingle,
            theme: ReadingTheme::Normal,
            rotation: PageRotation::Deg0,
            max_zoom: MAX_ZOOM,
            fit: Fit::None,
            current_page: PageIndex::new(0),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
        }
    }
}

impl ViewportState {
    /// Visible rectangle in virtual document canvas coordinates (zoom = 1.0).
    pub fn visible_doc_rect(&self) -> DocRect {
        let inv = 1.0 / self.zoom.max(MIN_ZOOM);
        DocRect::new(
            self.scroll_x * inv,
            self.scroll_y * inv,
            self.viewport_width * inv,
            self.viewport_height * inv,
        )
    }

    pub fn screen_to_doc(&self, pt: ViewportPoint) -> DocPoint {
        let inv = 1.0 / self.zoom.max(MIN_ZOOM);
        DocPoint::new((self.scroll_x + pt.x) * inv, (self.scroll_y + pt.y) * inv)
    }

    pub fn doc_to_screen(&self, pt: DocPoint) -> ViewportPoint {
        ViewportPoint::new(pt.x * self.zoom - self.scroll_x, pt.y * self.zoom - self.scroll_y)
    }

    pub fn doc_rect_to_screen(&self, rect: DocRect) -> [f32; 4] {
        [
            rect.x * self.zoom - self.scroll_x,
            rect.y * self.zoom - self.scroll_y,
            rect.width * self.zoom,
            rect.height * self.zoom,
        ]
    }

    /// Like `doc_rect_to_screen`, with the edges on whole pixels so that they are crisp and
    /// neighbors meet without a seam.
    pub fn doc_rect_to_pixels(&self, rect: DocRect) -> [f32; 4] {
        let snap = |v: f32| (v * self.backing_scale).round() / self.backing_scale;
        let [x, y, w, h] = self.doc_rect_to_screen(rect);
        let (left, top) = (snap(x), snap(y));
        [left, top, snap(x + w) - left, snap(y + h) - top]
    }

    /// The window changed size. A page that was fitted to it stays so, at the same place.
    pub fn resize(&mut self, width: f32, height: f32, layout: &LayoutEngine) {
        if (self.viewport_width, self.viewport_height) == (width, height) {
            return;
        }
        let page = self.active_page(layout);
        let top = (self.scroll_y + self.top_inset_pt) / self.zoom;
        (self.viewport_width, self.viewport_height) = (width, height);
        match (self.fit, page) {
            (Fit::Width, _) => {
                self.zoom = self.fit_width_zoom(layout);
                self.scroll_y = top * self.zoom - self.top_inset_pt;
            }
            (Fit::Page, Some(page)) => self.fit_to(page, layout),
            _ => {}
        }
        self.clamp_scroll(layout);
    }

    /// Zoom multiplicatively while keeping `anchor_screen` pinned to the same document point.
    pub fn zoom_at_screen_point(&mut self, factor: f32, anchor_screen: ViewportPoint, layout: &LayoutEngine) {
        let anchor_doc = self.screen_to_doc(anchor_screen);
        let (min, max) = self.zoom_limits(layout);
        // Scrolling onto a page with tighter limits must not make the next step jump.
        let new_zoom = (self.zoom * factor).clamp(min.min(self.zoom), max.max(self.zoom));
        self.zoom = new_zoom;
        self.fit = Fit::None;
        self.scroll_x = anchor_doc.x * new_zoom - anchor_screen.x;
        self.scroll_y = anchor_doc.y * new_zoom - anchor_screen.y;
        self.clamp_scroll(layout);
    }

    /// Set how finely the page being read is sampled, in pixels per point, if it is a scan or
    /// photo. Enlarging one much beyond its own pixels only shows blur.
    pub fn set_image_resolution(&mut self, px_per_pt: Option<f32>) {
        self.max_zoom = px_per_pt.map_or(MAX_ZOOM, |d| (d * 2.0).clamp(MAX_ZOOM_FLOOR, MAX_ZOOM));
    }

    /// Smallest and largest zoom for the page being read. The smallest shows it at half the
    /// size that fits the window.
    pub fn zoom_limits(&self, layout: &LayoutEngine) -> (f32, f32) {
        let fit_width = self.fit_width_zoom(layout);
        let fit_page = self.active_page(layout).and_then(|p| self.fit_page_zoom(p, layout)).unwrap_or(1.0);
        let min = (fit_page * 0.5).min(fit_width).clamp(MIN_ZOOM, 1.0);
        (min, self.max_zoom.max(fit_width))
    }

    pub fn can_zoom_in(&self, layout: &LayoutEngine) -> bool {
        self.zoom < self.zoom_limits(layout).1 * 0.999
    }

    pub fn can_zoom_out(&self, layout: &LayoutEngine) -> bool {
        self.zoom > self.zoom_limits(layout).0 * 1.001
    }

    pub fn set_zoom_centered(&mut self, new_zoom: f32, layout: &LayoutEngine) {
        let center = ViewportPoint::new(self.viewport_width * 0.5, self.viewport_height * 0.5);
        let factor = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM) / self.zoom.max(MIN_ZOOM);
        self.zoom_at_screen_point(factor, center, layout);
    }

    pub fn scroll_by(&mut self, dx: f32, dy: f32, layout: &LayoutEngine) {
        self.scroll_x += dx;
        self.scroll_y += dy;
        self.clamp_scroll(layout);
    }

    /// Scroll by one step. In single page mode, a step that cannot move turns the page.
    pub fn step_by(&mut self, dy: f32, layout: &LayoutEngine) {
        let before = self.scroll_y;
        self.scroll_by(0.0, dy, layout);
        if (self.scroll_y - before).abs() < 0.5 {
            self.turn_page(dy > 0.0, layout);
        }
    }

    /// Show the next page from its top, or the previous one from its bottom.
    /// Only acts in single page mode; returns whether the page changed.
    pub fn turn_page(&mut self, forward: bool, layout: &LayoutEngine) -> bool {
        if layout.mode() != LayoutMode::SinglePage {
            return false;
        }
        let step = if forward { 1 } else { -1 };
        let target = self.current_page.0.checked_add_signed(step).map(PageIndex::new);
        let Some(page) = target.and_then(|p| layout.page(p)) else {
            return false;
        };
        self.current_page = page.page;
        self.scroll_y = if forward { f32::MIN } else { f32::MAX };
        self.clamp_scroll(layout);
        true
    }

    /// Top and bottom of the scrollable content at zoom 1.0.
    fn content_span(&mut self, layout: &LayoutEngine) -> (f32, f32) {
        if layout.mode() == LayoutMode::SinglePage && layout.page_count() > 0 {
            let last = PageIndex::new(layout.page_count() as u32 - 1);
            self.current_page = self.current_page.min(last);
            if let Some(p) = layout.page(self.current_page) {
                let margin = layout.config().canvas_margin_pt;
                return (p.rect.y - margin, p.rect.bottom() + margin);
            }
        }
        (0.0, layout.total_height())
    }

    pub fn clamp_scroll(&mut self, layout: &LayoutEngine) {
        let content_w = layout.total_width() * self.zoom;
        let (top, bottom) = self.content_span(layout);
        let (top, bottom) = (top * self.zoom, bottom * self.zoom);
        let content_h = bottom - top;

        if content_w <= self.viewport_width {
            self.scroll_x = -(self.viewport_width - content_w) * 0.5;
        } else {
            self.scroll_x = self.scroll_x.clamp(0.0, content_w - self.viewport_width);
        }

        let min_y = top - self.top_inset_pt;
        let max_y = bottom - self.viewport_height + self.bottom_inset_pt;
        if content_h + self.top_inset_pt + self.bottom_inset_pt <= self.viewport_height {
            self.scroll_y = top - (self.viewport_height - content_h) * 0.5;
        } else {
            self.scroll_y = self.scroll_y.clamp(min_y, max_y.max(min_y));
        }
    }

    /// The page being read. Of two side by side, the one last jumped to or clicked.
    pub fn active_page(&self, layout: &LayoutEngine) -> Option<PageIndex> {
        let nearest = layout.active_page(self.visible_doc_rect())?;
        let row = layout.row(nearest);
        Some(if row.contains(&self.current_page.as_usize()) {
            self.current_page
        } else {
            nearest
        })
    }

    /// Mark a page on show as the active one, without scrolling.
    pub fn set_current_page(&mut self, page: PageIndex, layout: &LayoutEngine) {
        if layout.mode() != LayoutMode::SinglePage {
            self.current_page = page;
        }
    }

    fn fit_width_zoom(&self, layout: &LayoutEngine) -> f32 {
        (self.viewport_width / layout.total_width().max(1.0)).clamp(MIN_ZOOM, MAX_ZOOM)
    }

    /// Move from `old` to `new`, a different arrangement of the same pages, staying on the
    /// same page. Two pages side by side are always shown whole.
    pub fn change_layout(&mut self, old: &LayoutEngine, new: &LayoutEngine) {
        let page = self.active_page(old).unwrap_or(PageIndex::new(0));
        let fit = self.fit_width_zoom(new);
        let spread = matches!(new.mode(), LayoutMode::TwoPageSpread | LayoutMode::TwoPageCover);
        if self.fit == Fit::Width || (spread && self.zoom > fit) {
            self.zoom = fit;
            self.fit = Fit::Width;
        } else {
            self.fit = Fit::None;
        }
        self.jump_to_page(page, new, false);
    }

    pub fn fit_width(&mut self, layout: &LayoutEngine) {
        let w = layout.total_width();
        if w > 0.0 && self.viewport_width > 0.0 {
            self.set_zoom_centered(self.fit_width_zoom(layout), layout);
            self.fit = Fit::Width;
        }
    }

    /// Zoom at which a page, or the pair it is in, fits the window.
    fn fit_page_zoom(&self, active: PageIndex, layout: &LayoutEngine) -> Option<f32> {
        let row = &layout.pages()[layout.row(active)];
        let (first, last) = (row.first()?, row.last()?);
        let height = first.rect.bottom().max(last.rect.bottom()) - first.rect.y.min(last.rect.y);
        let width = last.rect.right() - first.rect.x;
        let pad = layout.config().canvas_margin_pt * 2.0;
        let avail_h = (self.viewport_height - self.top_inset_pt - self.bottom_inset_pt).max(60.0);
        let zx = self.viewport_width / (width + pad).max(1.0);
        let zy = avail_h / (height + pad).max(1.0);
        Some(zx.min(zy).clamp(MIN_ZOOM, MAX_ZOOM))
    }

    pub fn fit_page(&mut self, layout: &LayoutEngine) {
        self.fit_to(self.active_page(layout).unwrap_or(PageIndex::new(0)), layout);
    }

    fn fit_to(&mut self, active: PageIndex, layout: &LayoutEngine) {
        let Some(zoom) = self.fit_page_zoom(active, layout) else {
            return;
        };
        let row = &layout.pages()[layout.row(active)];
        let top = row.iter().map(|p| p.rect.y).fold(f32::INFINITY, f32::min);
        self.current_page = active;
        self.zoom = zoom;
        self.fit = Fit::Page;
        self.scroll_y = (top - layout.config().canvas_margin_pt) * zoom - self.top_inset_pt;
        self.clamp_scroll(layout);
    }

    pub fn actual_size(&mut self, layout: &LayoutEngine) {
        self.set_zoom_centered(1.0, layout);
    }

    /// Jump to `page`, recording the previous active page on the back stack.
    pub fn jump_to_page(&mut self, page: PageIndex, layout: &LayoutEngine, record_history: bool) {
        if record_history
            && let Some(cur) = self.active_page(layout)
            && cur != page
        {
            self.back_stack.push((cur, self.offset_on(cur, layout)));
            self.forward_stack.clear();
        }
        if let Some(p) = layout.page(page) {
            self.current_page = page;
            self.scroll_y = (p.rect.y - layout.config().canvas_margin_pt).max(0.0) * self.zoom
                - self.top_inset_pt;
            self.clamp_scroll(layout);
        }
    }

    /// Center a specific point on a page (for search results) inside the viewport.
    pub fn reveal_page_point(&mut self, page: PageIndex, pt: PagePoint, layout: &LayoutEngine) {
        if let Some(p) = layout.page(page) {
            self.current_page = page;
            let doc_pt = DocPoint::new(p.rect.x + pt.x, p.rect.y + pt.y);
            self.scroll_x = doc_pt.x * self.zoom - self.viewport_width * 0.5;
            self.scroll_y = doc_pt.y * self.zoom - self.viewport_height * 0.5;
            self.clamp_scroll(layout);
        }
    }

    /// Follow a link to a point, which ends up near the top. The way back is kept.
    pub fn follow_to(&mut self, page: PageIndex, pt: PagePoint, layout: &LayoutEngine) {
        let from = self.active_page(layout).map(|p| (p, self.offset_on(p, layout)));
        self.jump_to_page(page, layout, false);
        self.return_to(page, pt.y - 60.0, layout);
        if let Some(from) = from {
            self.back_stack.push(from);
            self.forward_stack.clear();
        }
    }

    fn offset_on(&self, page: PageIndex, layout: &LayoutEngine) -> f32 {
        layout.page(page).map_or(0.0, |p| (self.scroll_y + self.top_inset_pt) / self.zoom - p.rect.y)
    }

    fn return_to(&mut self, page: PageIndex, offset: f32, layout: &LayoutEngine) {
        if let Some(p) = layout.page(page) {
            self.current_page = page;
            self.scroll_y = (p.rect.y + offset) * self.zoom - self.top_inset_pt;
            self.clamp_scroll(layout);
        }
    }

    pub fn go_back(&mut self, layout: &LayoutEngine) -> Option<PageIndex> {
        let (target, offset) = self.back_stack.pop()?;
        if let Some(cur) = self.active_page(layout) {
            self.forward_stack.push((cur, self.offset_on(cur, layout)));
        }
        self.jump_to_page(target, layout, false);
        self.return_to(target, offset, layout);
        Some(target)
    }

    pub fn go_forward(&mut self, layout: &LayoutEngine) -> Option<PageIndex> {
        let (target, offset) = self.forward_stack.pop()?;
        if let Some(cur) = self.active_page(layout) {
            self.back_stack.push((cur, self.offset_on(cur, layout)));
        }
        self.jump_to_page(target, layout, false);
        self.return_to(target, offset, layout);
        Some(target)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward_stack.is_empty()
    }
}

/// Where a scroll event belongs in a trackpad gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPhase {
    /// Fingers just touched down.
    Began,
    /// Fingers are moving.
    Moving,
    /// The glide after the fingers lifted.
    Momentum,
    /// A mouse wheel, which has no phases.
    Wheel,
}

/// How far past the edge of a page to scroll before it turns, in points.
const TURN_DISTANCE: f32 = 48.0;
/// Shortest time between two page turns with a mouse wheel, in seconds.
const WHEEL_TURN_INTERVAL: f64 = 0.3;

/// Decides when scrolling past the edge turns the page in single page mode:
/// at most once per trackpad gesture, and never from the glide after it.
#[derive(Debug, Clone, Copy, Default)]
pub struct PageTurner {
    past_edge: f32,
    turned: bool,
    turned_at: Option<f64>,
}

impl PageTurner {
    pub fn scroll(
        &mut self,
        viewport: &mut ViewportState,
        (dx, dy): (f32, f32),
        phase: ScrollPhase,
        time: f64,
        layout: &LayoutEngine,
    ) {
        if layout.mode() != LayoutMode::SinglePage {
            viewport.scroll_by(dx, dy, layout);
            return;
        }
        match phase {
            ScrollPhase::Began => *self = Self::default(),
            ScrollPhase::Wheel => {
                self.turned = self
                    .turned_at
                    .is_some_and(|t| (0.0..WHEEL_TURN_INTERVAL).contains(&(time - t)));
            }
            ScrollPhase::Moving | ScrollPhase::Momentum => {}
        }
        // What is left of the scroll that turned the page must not move the new one.
        if self.turned {
            return;
        }
        let before = viewport.scroll_y;
        viewport.scroll_by(dx, dy, layout);
        let left_over = dy - (viewport.scroll_y - before);
        if phase == ScrollPhase::Momentum || dx.abs() > dy.abs() {
            return;
        }
        if left_over.abs() < 0.5 || left_over * self.past_edge < 0.0 {
            self.past_edge = 0.0;
        }
        self.past_edge += left_over;
        if self.past_edge.abs() >= TURN_DISTANCE {
            self.turned = viewport.turn_page(self.past_edge > 0.0, layout);
            self.past_edge = 0.0;
            self.turned_at = self.turned.then_some(time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::PageSize;
    use crate::layout::LayoutConfig;

    #[test]
    fn going_back_returns_to_the_line_that_was_read() {
        let pages = [PageSize { width_pt: 612.0, height_pt: 792.0 }; 10];
        let layout = LayoutEngine::build(&pages, LayoutMode::ContinuousSingle, LayoutConfig::default());
        let mut v = ViewportState { zoom: 1.5, ..ViewportState::default() };
        v.jump_to_page(PageIndex::new(2), &layout, false);
        v.scroll_y += 333.0;
        let reading = v.scroll_y;

        v.follow_to(PageIndex::new(8), PagePoint::new(300.0, 500.0), &layout);
        let page = layout.page(PageIndex::new(8)).unwrap().rect;
        let shown = v.doc_to_screen(DocPoint::new(page.x + 300.0, page.y + 500.0));
        assert!((shown.y - 90.0).abs() < 1.0, "{shown:?}");
        let followed = v.scroll_y;

        v.go_back(&layout);
        assert!((v.scroll_y - reading).abs() < 1.0, "{} {reading}", v.scroll_y);
        v.go_forward(&layout);
        assert!((v.scroll_y - followed).abs() < 1.0, "{} {followed}", v.scroll_y);
    }
}
