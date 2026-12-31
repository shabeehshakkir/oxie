use crate::geometry::{PagePoint, PageRect};
use crate::text_structure::{PageStructure, TextBlock, TextLine, format_clean_range};

/// Unique identifier for an open document session within the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(pub u64);

/// Zero-based page index inside a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageIndex(pub u32);

impl PageIndex {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Clockwise view rotation in 90-degree increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum PageRotation {
    #[default]
    Deg0 = 0,
    Deg90 = 1,
    Deg180 = 2,
    Deg270 = 3,
}

impl PageRotation {
    pub fn cw(self) -> Self {
        Self::from_u8((self.quarter_turns() + 1) % 4)
    }

    pub fn ccw(self) -> Self {
        Self::from_u8((self.quarter_turns() + 3) % 4)
    }

    pub const fn quarter_turns(self) -> u8 {
        self as u8
    }

    pub const fn degrees(self) -> u16 {
        self as u16 * 90
    }

    pub fn from_u8(v: u8) -> Self {
        match v % 4 {
            1 => Self::Deg90,
            2 => Self::Deg180,
            3 => Self::Deg270,
            _ => Self::Deg0,
        }
    }

    pub fn rotate_size(self, size: PageSize) -> PageSize {
        match self {
            Self::Deg0 | Self::Deg180 => size,
            Self::Deg90 | Self::Deg270 => PageSize::new(size.height_pt, size.width_pt),
        }
    }
}

/// Rotate a top-down unrotated page rect into rotated top-down display page space.
pub fn rotate_page_rect(rect: PageRect, orig_size: PageSize, rot: PageRotation) -> PageRect {
    let w = orig_size.width_pt;
    let h = orig_size.height_pt;
    match rot {
        PageRotation::Deg0 => rect,
        PageRotation::Deg90 => PageRect::new(h - rect.bottom(), rect.x, rect.height, rect.width),
        PageRotation::Deg180 => {
            PageRect::new(w - rect.right(), h - rect.bottom(), rect.width, rect.height)
        }
        PageRotation::Deg270 => PageRect::new(rect.y, w - rect.right(), rect.height, rect.width),
    }
}

/// Map a point from rotated top-down display page space back to unrotated page space.
pub fn unrotate_page_point(pt: PagePoint, orig_size: PageSize, rot: PageRotation) -> PagePoint {
    let w = orig_size.width_pt;
    let h = orig_size.height_pt;
    match rot {
        PageRotation::Deg0 => pt,
        PageRotation::Deg90 => PagePoint::new(pt.y, h - pt.x),
        PageRotation::Deg180 => PagePoint::new(w - pt.x, h - pt.y),
        PageRotation::Deg270 => PagePoint::new(w - pt.y, pt.x),
    }
}

/// Physical page size in PDF points (1/72 inch).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PageSize {
    pub width_pt: f32,
    pub height_pt: f32,
}

impl PageSize {
    pub const fn new(width_pt: f32, height_pt: f32) -> Self {
        Self {
            width_pt,
            height_pt,
        }
    }

    pub fn aspect(self) -> f32 {
        if self.height_pt > 0.0 {
            self.width_pt / self.height_pt
        } else {
            1.0
        }
    }
}

/// Identify common standard paper sizes within 4 pt tolerance (orientation-independent).
pub fn paper_size_name(size: PageSize) -> Option<&'static str> {
    let (short, long) = if size.width_pt <= size.height_pt {
        (size.width_pt, size.height_pt)
    } else {
        (size.height_pt, size.width_pt)
    };
    let near = |a: f32, b: f32| (a - b).abs() <= 4.0;
    if near(short, 612.0) && near(long, 792.0) {
        Some("US Letter")
    } else if near(short, 612.0) && near(long, 1008.0) {
        Some("US Legal")
    } else if near(short, 792.0) && near(long, 1224.0) {
        Some("Tabloid")
    } else if near(short, 595.3) && near(long, 841.9) {
        Some("A4")
    } else if near(short, 841.9) && near(long, 1190.6) {
        Some("A3")
    } else if near(short, 419.5) && near(long, 595.3) {
        Some("A5")
    } else if near(short, 498.9) && near(long, 708.7) {
        Some("B5")
    } else if (long / short.max(1.0) - 16.0 / 9.0).abs() < 0.03 {
        Some("16:9 Slide")
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageInfo {
    pub index: PageIndex,
    pub size: PageSize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub page_count: u32,
    /// The numbers printed on the pages, such as "iv". Empty if the PDF does not say.
    pub page_labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub title: String,
    pub target_page: Option<PageIndex>,
    pub children: Vec<OutlineItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkTarget {
    /// A page, and where on it if the link says so.
    InternalPage(PageIndex, Option<PagePoint>),
    ExternalUri(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageLink {
    pub rect: PageRect,
    pub target: LinkTarget,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextChar {
    pub ch: char,
    pub rect: PageRect,
    pub font_size: f32,
    pub font_weight: i32,
    pub is_hyphen: bool,
    pub is_generated: bool,
}

impl TextChar {
    pub const fn simple(ch: char, rect: PageRect) -> Self {
        Self {
            ch,
            rect,
            font_size: rect.height,
            font_weight: 400,
            is_hyphen: false,
            is_generated: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageText {
    pub chars: Vec<TextChar>,
    pub full_text: String,
    pub from_ocr: bool,
    structure: PageStructure,
}

impl PageText {
    pub fn from_chars(chars: Vec<TextChar>) -> Self {
        let mut full_text = String::with_capacity(chars.len());
        for c in &chars {
            full_text.push(c.ch);
        }
        let structure = PageStructure::analyze(&chars);
        Self {
            chars,
            full_text,
            from_ocr: false,
            structure,
        }
    }

    pub fn from_ocr_chars(chars: Vec<TextChar>) -> Self {
        let mut page_text = Self::from_chars(chars);
        page_text.from_ocr = true;
        page_text
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn lines(&self) -> &[TextLine] {
        &self.structure.lines
    }

    pub fn blocks(&self) -> &[TextBlock] {
        &self.structure.blocks
    }

    pub fn word_count(&self) -> usize {
        self.structure.word_count
    }

    pub fn body_font_size(&self) -> f32 {
        self.structure.body_font_size
    }

    pub fn detected_headings(&self, page: PageIndex) -> Vec<OutlineItem> {
        self.structure.detected_headings(&self.chars, page)
    }

    pub fn word_range_at(&self, char_idx: usize) -> (usize, usize) {
        self.structure.word_range_at(&self.chars, char_idx)
    }

    pub fn line_range_at(&self, char_idx: usize) -> (usize, usize) {
        self.structure
            .line_range_at(char_idx)
            .unwrap_or_else(|| self.word_range_at(char_idx))
    }

    pub fn block_range_at(&self, char_idx: usize) -> (usize, usize) {
        self.structure
            .block_range_at(char_idx)
            .unwrap_or_else(|| self.line_range_at(char_idx))
    }

    /// Return the character index whose box contains or is closest to `pt`
    /// within a small hit tolerance. Exact containment always beats tolerance hits.
    pub fn char_index_at(&self, pt: PagePoint, tolerance_pt: f32) -> Option<usize> {
        let mut best: Option<(usize, u8, f32)> = None;
        for (idx, tc) in self.chars.iter().enumerate() {
            if tc.ch.is_control() {
                continue;
            }
            let r = tc.rect;
            if r.width <= 0.0 && r.height <= 0.0 {
                continue;
            }
            let exact = r.contains(pt);
            let expanded = PageRect::new(
                r.x - tolerance_pt,
                r.y - tolerance_pt,
                r.width + tolerance_pt * 2.0,
                r.height + tolerance_pt * 2.0,
            );
            if exact || expanded.contains(pt) {
                let rank = if exact { 0u8 } else { 1u8 };
                let cx = r.x + r.width * 0.5;
                let cy = r.y + r.height * 0.5;
                let dist_sq = (pt.x - cx).powi(2) + (pt.y - cy).powi(2);
                if best.is_none_or(|(_, br, bd)| (rank, dist_sq) < (br, bd)) {
                    best = Some((idx, rank, dist_sq));
                }
            }
        }
        best.map(|(idx, _, _)| idx)
    }

    /// Return the nearest selectable character index on the page (used during drag selection).
    pub fn nearest_char_index(&self, pt: PagePoint) -> Option<usize> {
        if let Some(exact) = self.chars.iter().enumerate().find_map(|(idx, tc)| {
            if !tc.ch.is_control()
                && (tc.rect.width > 0.0 || tc.rect.height > 0.0)
                && tc.rect.contains(pt)
            {
                Some(idx)
            } else {
                None
            }
        }) {
            return Some(exact);
        }
        let mut best: Option<(usize, f32)> = None;
        for (idx, tc) in self.chars.iter().enumerate() {
            if tc.ch.is_control() || (tc.rect.width <= 0.0 && tc.rect.height <= 0.0) {
                continue;
            }
            let r = tc.rect;
            let cx = r.x + r.width * 0.5;
            let cy = r.y + r.height * 0.5;
            // Weight Y distance more heavily so dragging sideways sticks to the active line.
            let dx = pt.x - cx;
            let dy = (pt.y - cy) * 2.5;
            let dist_sq = dx * dx + dy * dy;
            if best.is_none_or(|(_, d)| dist_sq < d) {
                best = Some((idx, dist_sq));
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Literal character slice preserving exact line breaks.
    pub fn slice_text(&self, start: usize, end: usize) -> String {
        self.raw_text(start, end)
    }

    pub fn raw_text(&self, start: usize, end: usize) -> String {
        let lo = start.min(end).min(self.chars.len());
        let hi = start.max(end).min(self.chars.len());
        self.chars[lo..hi].iter().map(|c| c.ch).collect()
    }

    /// Clean unwrapped text: expands ligatures, removes soft hyphens at line wraps,
    /// joins wrapped paragraph lines with spaces, and separates blocks with `\n\n`.
    pub fn clean_text(&self, start: usize, end: usize) -> String {
        format_clean_range(&self.chars, &self.structure.lines, start, end)
    }

    /// Compute coalesced highlight rectangles for the half-open char range `[start, end)`.
    pub fn selection_rects(&self, start: usize, end: usize) -> Vec<PageRect> {
        let lo = start.min(end).min(self.chars.len());
        let hi = start.max(end).min(self.chars.len());
        if lo >= hi {
            return Vec::new();
        }
        let raw: Vec<PageRect> = self.chars[lo..hi]
            .iter()
            .filter(|c| !c.ch.is_control() && c.rect.width > 0.0 && c.rect.height > 0.0)
            .map(|c| c.rect)
            .collect();
        coalesce_line_rects(&raw)
    }
}

/// Merge adjacent character rectangles that sit on the same text line into clean highlight strips.
pub fn coalesce_line_rects(rects: &[PageRect]) -> Vec<PageRect> {
    let mut out: Vec<PageRect> = Vec::new();
    for &rect in rects {
        if let Some(last) = out.last_mut() {
            // Letters lying on their side are wider than they are tall, and follow each other
            // up or down the page.
            let lying = rect.width > rect.height * 1.02 && (rect.width - last.width).abs() <= rect.width * 0.05;
            if lying && (rect.x - last.x).abs() <= rect.width * 0.1 {
                let gap = (rect.y - last.bottom()).max(last.y - rect.bottom());
                if gap <= rect.width * 1.2 {
                    *last = last.union(rect);
                    continue;
                }
            }
            if lying && last.height > last.width {
                out.push(rect);
                continue;
            }
            let last_mid_y = last.y + last.height * 0.5;
            let rect_mid_y = rect.y + rect.height * 0.5;
            let max_h = last.height.max(rect.height).max(1.0);
            let same_line = (last_mid_y - rect_mid_y).abs() <= max_h * 0.55;
            let horizontal_gap = rect.x - last.right();
            // Text that is upside down, or read from right to left, goes on at the left.
            let leftward_gap = last.x - rect.right();
            let close_enough = horizontal_gap <= max_h * 1.2 && leftward_gap <= max_h * 0.6;
            if same_line && close_enough {
                *last = last.union(rect);
                continue;
            }
        }
        out.push(rect);
    }
    out
}

/// GPU reading theme applied in the Metal fragment shader with zero re-rasterization cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum ReadingTheme {
    #[default]
    Normal = 0,
    SmartDark = 1,
    Sepia = 2,
    HighContrast = 3,
}

impl ReadingTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::SmartDark => "Smart Dark",
            Self::Sepia => "Sepia",
            Self::HighContrast => "High Contrast",
        }
    }

    /// How an RGB color on the page appears under this theme. Mirrors
    /// `apply_reading_theme` in `oxie.metal`, for native views drawn over the page.
    pub fn apply(self, [r, g, b]: [f32; 3]) -> [f32; 3] {
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        match self {
            Self::Normal => [r, g, b],
            Self::SmartDark => {
                let chroma = 0.85 - 0.20 * ((luma - 0.5).abs() * 2.0);
                let cb = (-0.168736 * r - 0.331264 * g + 0.5 * b) * chroma;
                let cr = (0.5 * r - 0.418688 * g - 0.081312 * b) * chroma;
                let y = 0.11 + 0.80 * (1.0 - luma);
                [
                    y + 1.402 * cr,
                    y - 0.344136 * cb - 0.714136 * cr,
                    y + 1.772 * cb,
                ]
                .map(|c| c.clamp(0.0, 1.0))
            }
            Self::Sepia => {
                let mix = |ink: f32, paper: f32, c: f32, tint: f32| {
                    ((ink + (paper - ink) * luma) * 0.65 + c * tint * 0.35).clamp(0.0, 1.0)
                };
                [
                    mix(0.17, 0.96, r, 0.98),
                    mix(0.14, 0.93, g, 0.95),
                    mix(0.11, 0.86, b, 0.88),
                ]
            }
            Self::HighContrast => {
                let t = ((1.0 - luma - 0.15) / 0.70).clamp(0.0, 1.0);
                [0.05 + 0.95 * t * t * (3.0 - 2.0 * t); 3]
            }
        }
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::SmartDark,
            2 => Self::Sepia,
            3 => Self::HighContrast,
            _ => Self::Normal,
        }
    }
}

/// Page arrangement modes inside the virtual document canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LayoutMode {
    #[default]
    ContinuousSingle,
    SinglePage,
    TwoPageSpread,
    TwoPageCover,
}

impl LayoutMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::ContinuousSingle => "Continuous",
            Self::SinglePage => "Single Page",
            Self::TwoPageSpread => "Two-Page Spread",
            Self::TwoPageCover => "Two-Page Cover",
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Self::ContinuousSingle => 0,
            Self::SinglePage => 1,
            Self::TwoPageSpread => 2,
            Self::TwoPageCover => 3,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SinglePage,
            2 => Self::TwoPageSpread,
            3 => Self::TwoPageCover,
            _ => Self::ContinuousSingle,
        }
    }
}
