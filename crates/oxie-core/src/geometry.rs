//! Strongly-typed coordinate spaces so bottom-up PDF points cannot be mixed
//! with top-down page, document, or viewport coordinates.

/// Point in PDF user space (72 DPI, origin bottom-left, +Y up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPoint {
    pub x: f32,
    pub y: f32,
}

impl PdfPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Rectangle in PDF user space (72 DPI, origin bottom-left, +Y up, top >= bottom).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfRect {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
}

impl PdfRect {
    pub const fn new(left: f32, bottom: f32, right: f32, top: f32) -> Self {
        Self {
            left,
            bottom,
            right,
            top,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.top - self.bottom).max(0.0)
    }
}

/// Point in top-down page space (72 DPI, origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PagePoint {
    pub x: f32,
    pub y: f32,
}

impl PagePoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Rectangle in top-down page space (72 DPI, origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PageRect {
    /// Whether every edge is within `tolerance` points of the other's.
    pub fn is_close_to(self, other: Self, tolerance: f32) -> bool {
        (self.x - other.x).abs() <= tolerance
            && (self.y - other.y).abs() <= tolerance
            && (self.right() - other.right()).abs() <= tolerance
            && (self.bottom() - other.bottom()).abs() <= tolerance
    }

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, pt: PagePoint) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    pub fn contains_rect(self, other: PageRect) -> bool {
        other.x >= self.x && other.right() <= self.right() && other.y >= self.y && other.bottom() <= self.bottom()
    }

    pub fn intersects(self, other: PageRect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn union(self, other: PageRect) -> PageRect {
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self.right().max(other.right());
        let max_y = self.bottom().max(other.bottom());
        PageRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

/// Point in virtual document canvas space (logical points at zoom=1.0, origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocPoint {
    pub x: f32,
    pub y: f32,
}

impl DocPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Rectangle in virtual document canvas space (logical points at zoom=1.0, origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DocRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl DocRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn contains(self, pt: DocPoint) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    pub fn intersects(self, other: DocRect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn intersection(self, other: DocRect) -> Option<DocRect> {
        let min_x = self.x.max(other.x);
        let min_y = self.y.max(other.y);
        let max_x = self.right().min(other.right());
        let max_y = self.bottom().min(other.bottom());
        if max_x > min_x && max_y > min_y {
            Some(DocRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
        } else {
            None
        }
    }
}

/// Point in view/screen logical points (origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportPoint {
    pub x: f32,
    pub y: f32,
}

impl ViewportPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Rectangle in view/screen logical points (origin top-left, +Y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl ViewportRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Size in integer device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

impl PixelSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn byte_len_rgba8(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// Grid coordinate of a tile within a page at a specific zoom bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCoord {
    pub col: u32,
    pub row: u32,
}

impl TileCoord {
    pub const fn new(col: u32, row: u32) -> Self {
        Self { col, row }
    }
}

/// Convert a bottom-up PDF point into a top-down page point.
pub fn pdf_to_page_point(pt: PdfPoint, page_height_pt: f32) -> PagePoint {
    PagePoint::new(pt.x, page_height_pt - pt.y)
}

/// Convert a top-down page point into a bottom-up PDF point.
pub fn page_to_pdf_point(pt: PagePoint, page_height_pt: f32) -> PdfPoint {
    PdfPoint::new(pt.x, page_height_pt - pt.y)
}

/// Convert a bottom-up PDF rect into a top-down page rect.
pub fn pdf_to_page_rect(rect: PdfRect, page_height_pt: f32) -> PageRect {
    let min_x = rect.left.min(rect.right);
    let max_x = rect.left.max(rect.right);
    let min_y_pdf = rect.bottom.min(rect.top);
    let max_y_pdf = rect.bottom.max(rect.top);
    let y = page_height_pt - max_y_pdf;
    let height = max_y_pdf - min_y_pdf;
    PageRect::new(min_x, y, max_x - min_x, height)
}

/// Convert a top-down page rect into a bottom-up PDF rect.
pub fn page_to_pdf_rect(rect: PageRect, page_height_pt: f32) -> PdfRect {
    let top = page_height_pt - rect.y;
    let bottom = top - rect.height;
    PdfRect::new(rect.x, bottom, rect.right(), top)
}
