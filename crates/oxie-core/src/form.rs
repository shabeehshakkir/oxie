//! Form field, checkbox, and multi-column table detection domain model.
//!
//! Works uniformly for both real interactive AcroForm widgets and flat
//! (non-interactive) PDF tables, checklists, and blank form lines.

use crate::control::PlacedControl;
use crate::shape::Shape;
use crate::signature::PlacedSignature;
use crate::document::{PageIndex, PageSize, PageText};
use crate::geometry::{PagePoint, PageRect};
use crate::table_export::ExtractedTable;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormFieldSource {
    AcroWidget { annot_index: u32 },
    DetectedFlat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStyle {
    Check,
    Cross,
    Dot,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FormFieldKind {
    TextField {
        value: String,
        multiline: bool,
    },
    CheckBox {
        checked: bool,
    },
    RadioButton {
        checked: bool,
    },
    ComboBox {
        options: Vec<String>,
        selected: Option<usize>,
        value: String,
    },
    ListBox {
        options: Vec<String>,
        selected: Option<usize>,
    },
    TableCell {
        row: usize,
        col: usize,
        col_count: usize,
        existing_text: String,
    },
    CombField {
        cell_rects: Vec<PageRect>,
        existing_text: String,
    },
    BlankLine {
        existing_text: String,
    },
}

impl FormFieldKind {
    pub fn is_checkbox_like(&self) -> bool {
        matches!(self, Self::CheckBox { .. } | Self::RadioButton { .. })
    }

    pub fn is_radio(&self) -> bool {
        matches!(self, Self::RadioButton { .. })
    }

    pub fn is_checked(&self) -> bool {
        match self {
            Self::CheckBox { checked } | Self::RadioButton { checked } => *checked,
            _ => false,
        }
    }

    pub fn is_text_editable(&self) -> bool {
        matches!(
            self,
            Self::TextField { .. }
                | Self::TableCell { .. }
                | Self::CombField { .. }
                | Self::BlankLine { .. }
        )
    }

    pub fn current_text(&self) -> &str {
        match self {
            Self::TextField { value, .. } => value,
            Self::ComboBox { value, .. } => value,
            Self::TableCell { existing_text, .. } => existing_text,
            Self::CombField { existing_text, .. } => existing_text,
            Self::BlankLine { existing_text } => existing_text,
            _ => "",
        }
    }

    pub fn column_index(&self) -> Option<usize> {
        match self {
            Self::TableCell { col, .. } => Some(*col),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub id: u32,
    pub page: PageIndex,
    pub rect: PageRect,
    pub source: FormFieldSource,
    pub kind: FormFieldKind,
    pub name: String,
    pub font_size_pt: f32,
    pub read_only: bool,
}

impl FormField {
    pub fn is_acro(&self) -> bool {
        matches!(self.source, FormFieldSource::AcroWidget { .. })
    }

    /// A detected table cell that already holds text. It is part of the document
    /// (a label or data), not somewhere to type.
    pub fn is_printed_cell(&self) -> bool {
        !self.is_acro()
            && matches!(&self.kind, FormFieldKind::TableCell { existing_text, .. } if !existing_text.is_empty())
    }
}

/// Top-down page-space vector line segment extracted from PDF path objects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorSegment {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

/// Top-down page-space closed rectangular or circular path box extracted from PDF path objects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorBox {
    pub rect: PageRect,
    pub is_round: bool,
    pub is_stroked: bool,
    pub is_light_fill: bool,
}

impl VectorBox {
    pub fn square(rect: PageRect) -> Self {
        Self {
            rect,
            is_round: false,
            is_stroked: true,
            is_light_fill: false,
        }
    }
}

/// Text placed over the page as an annotation, as Preview and Acrobat save it.
#[derive(Debug, Clone, PartialEq)]
pub struct TypedNote {
    pub rect: PageRect,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct PageFormLayout {
    pub page: PageIndex,
    pub fields: Vec<FormField>,
    pub has_acro_widgets: bool,
    /// Areas the user has typed in. Table cells here stay fillable even though
    /// they now contain text.
    pub filled_rects: Vec<PageRect>,
    /// Text annotations that belong to no detected field.
    pub loose_notes: Vec<TypedNote>,
    /// Resolution of the page in pixels per point, when most of it is an image.
    pub scan_px_per_pt: Option<f32>,
    /// Signatures placed with Oxie, which can be picked up and moved.
    pub signatures: Vec<PlacedSignature>,
    pub shapes: Vec<Shape>,
    /// Form fields, buttons and links.
    pub controls: Vec<PlacedControl>,
    pub tables: Vec<ExtractedTable>,
}

impl PageFormLayout {
    pub fn empty(page: PageIndex) -> Self {
        Self {
            page,
            fields: Vec::new(),
            has_acro_widgets: false,
            filled_rects: Vec::new(),
            loose_notes: Vec::new(),
            scan_px_per_pt: None,
            signatures: Vec::new(),
            shapes: Vec::new(),
            controls: Vec::new(),
            tables: Vec::new(),
        }
    }

    pub fn table_at(&self, pt: PagePoint) -> Option<&ExtractedTable> {
        const NEAR: f32 = 4.0;
        let area = |t: &ExtractedTable| t.bounds.width * t.bounds.height;
        let here = |t: &&ExtractedTable| {
            let b = t.bounds;
            PageRect::new(b.x - NEAR, b.y - NEAR, b.width + NEAR * 2.0, b.height + NEAR * 2.0).contains(pt)
        };
        self.tables.iter().filter(here).min_by(|a, b| area(a).total_cmp(&area(b)))
    }

    pub fn field(&self, id: u32) -> Option<&FormField> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// Whether this field should be outlined, clickable, and reachable with Tab.
    pub fn is_fillable(&self, field: &FormField, include_flat: bool) -> bool {
        if field.read_only || (!include_flat && !field.is_acro()) {
            return false;
        }
        !field.is_printed_cell()
            || self
                .filled_rects
                .iter()
                .any(|r| rect_iou(*r, field.rect) > 0.6)
    }

    /// First or last text field on the page, for Tab arriving from another page.
    pub fn edge_text_field(&self, last: bool, include_flat: bool) -> Option<&FormField> {
        let mut fields = self
            .fields
            .iter()
            .filter(|f| f.kind.is_text_editable() && self.is_fillable(f, include_flat));
        if last { fields.next_back() } else { fields.next() }
    }

    /// Treat annotations left by other PDF apps as the contents of the fields they
    /// cover: text fills the field beneath it, and a small stamp ticks its checkbox.
    pub fn attach_annotations(&mut self, mut notes: Vec<TypedNote>, marks: &[PageRect]) {
        notes.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
        for field in &mut self.fields {
            if field.is_acro() || !field.kind.is_text_editable() {
                continue;
            }
            let (inside, rest): (Vec<_>, Vec<_>) = notes
                .into_iter()
                .partition(|n| field.rect.contains(rect_center(n.rect)));
            notes = rest;
            if inside.is_empty() {
                continue;
            }
            let joined = inside.iter().map(|n| n.text.trim()).collect::<Vec<_>>().join(" ");
            match &mut field.kind {
                FormFieldKind::CombField { existing_text, .. } => {
                    *existing_text = joined.chars().filter(|c| !c.is_whitespace()).collect();
                }
                FormFieldKind::TableCell { existing_text, .. }
                | FormFieldKind::BlankLine { existing_text } => {
                    if !existing_text.is_empty() {
                        existing_text.push(' ');
                    }
                    existing_text.push_str(&joined);
                    // Other apps place text freely, often a little above the line. Cover
                    // all of it, so none shows around the editor.
                    let top = inside.iter().map(|n| n.rect.y).fold(field.rect.y, f32::min);
                    let grow = (field.rect.y - top).min(8.0);
                    field.rect.y -= grow;
                    field.rect.height += grow;
                    self.filled_rects.push(field.rect);
                }
                _ => {}
            }
        }
        self.loose_notes = notes;

        for mark in marks {
            let best = self
                .fields
                .iter_mut()
                .filter(|f| !f.is_acro() && f.kind.is_checkbox_like())
                .map(|f| (intersection_area(f.rect, *mark) / (f.rect.width * f.rect.height).max(1.0), f))
                .filter(|(covered, _)| *covered >= 0.3)
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, field)) = best {
                match &mut field.kind {
                    FormFieldKind::CheckBox { checked } | FormFieldKind::RadioButton { checked } => {
                        *checked = true;
                    }
                    _ => {}
                }
            }
        }
    }

    /// The field occupying `rect`. Field ids change whenever a page is re-analyzed,
    /// so anything that outlives a layout must find its field by position.
    pub fn field_at_rect(&self, rect: PageRect) -> Option<&FormField> {
        self.fields
            .iter()
            .map(|f| (rect_iou(f.rect, rect), f))
            .filter(|(iou, _)| *iou > 0.6)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, f)| f)
    }

    /// What a click that hit no field should edit: the run of text under the
    /// pointer, or a new entry in the free space around it.
    pub fn entry_at(&self, pt: PagePoint, page_text: Option<&PageText>, page_size: PageSize) -> FormField {
        if let Some(note) = self.loose_notes.iter().find(|n| n.rect.contains(pt)) {
            return FormField {
                id: u32::MAX,
                page: self.page,
                rect: note.rect,
                source: FormFieldSource::DetectedFlat,
                kind: FormFieldKind::BlankLine { existing_text: note.text.clone() },
                name: "Text".to_string(),
                font_size_pt: (note.rect.height * 0.7).clamp(6.0, 36.0),
                read_only: false,
            };
        }
        let cell = self
            .fields
            .iter()
            .filter(|f| f.is_printed_cell() && f.rect.contains(pt))
            .min_by(|a, b| (a.rect.width * a.rect.height).total_cmp(&(b.rect.width * b.rect.height)))
            .map(|f| f.rect);
        let right_limit = cell.map_or(page_size.width_pt - 18.0, |c| c.right() - 1.0);
        let chars: &[crate::document::TextChar] = page_text.map_or(&[], |t| &t.chars);
        let run = page_text
            .and_then(|t| t.char_index_at(pt, 1.0))
            .filter(|&i| !chars[i].ch.is_whitespace())
            .map(|i| text_run_around(chars, i));

        let (x, y, h, right, text, size) = if let Some((rect, text, size)) = run {
            (rect.x - 3.0, rect.y, rect.height, rect.right() + 3.0, text, size)
        } else {
            let size = 11.0;
            let h = cell.map_or(16.0, |c| c.height.min(16.0));
            let y = match cell {
                Some(c) => (pt.y - h * 0.5).clamp(c.y, c.bottom() - h),
                None => (pt.y - h * 0.5).max(0.0),
            };
            (pt.x - 3.0, y, h, pt.x, String::new(), size)
        };
        // Grow rightwards into free space, stopping before the next text.
        let next_text = chars
            .iter()
            .filter(|c| {
                !c.ch.is_whitespace()
                    && c.rect.x >= right - 1.0
                    && c.rect.y < y + h - 2.0
                    && c.rect.bottom() > y + 2.0
            })
            .map(|c| c.rect.x - 3.0)
            .fold(right_limit, f32::min);
        let end = next_text.max(right).max(x + 24.0);
        FormField {
            id: u32::MAX,
            page: self.page,
            rect: PageRect::new(x, y, end - x, h),
            source: FormFieldSource::DetectedFlat,
            kind: FormFieldKind::BlankLine { existing_text: text },
            name: "Text".to_string(),
            font_size_pt: size,
            read_only: false,
        }
    }

    /// Hit test a top-down page point. Prefers real AcroWidgets, then checkboxes,
    /// then the smallest-area containing cell/field.
    pub fn hit_test(&self, pt: PagePoint, include_flat: bool) -> Option<&FormField> {
        let mut best: Option<&FormField> = None;
        for f in &self.fields {
            if !self.is_fillable(f, include_flat) {
                continue;
            }
            let pad = if f.kind.is_checkbox_like() { 5.0 } else { 1.5 };
            let r = PageRect::new(
                f.rect.x - pad,
                f.rect.y - pad,
                f.rect.width + pad * 2.0,
                f.rect.height + pad * 2.0,
            );
            if !r.contains(pt) {
                continue;
            }
            best = match best {
                None => Some(f),
                Some(prev) => {
                    let score = |cand: &FormField| -> (u8, u8, i32) {
                        let acro_rank = if cand.is_acro() { 0 } else { 1 };
                        let cb_rank = if cand.kind.is_checkbox_like() { 0 } else { 1 };
                        let area = (cand.rect.width * cand.rect.height).round() as i32;
                        (acro_rank, cb_rank, area)
                    };
                    if score(f) < score(prev) {
                        Some(f)
                    } else {
                        Some(prev)
                    }
                }
            };
        }
        best
    }

    /// Navigate text fields in reading order (`Tab` / `Shift+Tab`). Checkboxes are
    /// skipped because arriving on one would toggle it.
    pub fn next_field(
        &self,
        current_id: u32,
        backwards: bool,
        include_flat: bool,
    ) -> Option<&FormField> {
        let nav: Vec<&FormField> = self
            .fields
            .iter()
            .filter(|f| {
                f.id == current_id || (f.kind.is_text_editable() && self.is_fillable(f, include_flat))
            })
            .collect();
        if nav.len() < 2 {
            return None;
        }
        let pos = nav.iter().position(|f| f.id == current_id)?;
        let len = nav.len();
        let next = if backwards {
            (pos + len - 1) % len
        } else {
            (pos + 1) % len
        };
        Some(nav[next])
    }

    /// Navigate vertically within the same table column (`Enter` / `Shift+Enter`).
    pub fn next_in_same_column(
        &self,
        current_id: u32,
        backwards: bool,
        include_flat: bool,
    ) -> Option<&FormField> {
        let cur = self.field(current_id)?;
        let cur_cx = cur.rect.x + cur.rect.width * 0.5;
        let cur_col = cur.kind.column_index();
        let cur_y = cur.rect.y + cur.rect.height * 0.5;

        let mut candidates: Vec<&FormField> = self
            .fields
            .iter()
            .filter(|f| {
                if f.id == current_id
                    || !f.kind.is_text_editable()
                    || !self.is_fillable(f, include_flat)
                {
                    return false;
                }
                let fy = f.rect.y + f.rect.height * 0.5;
                if backwards { fy < cur_y - 3.0 } else { fy > cur_y + 3.0 }
            })
            .filter(|f| {
                if let (Some(cc), Some(fc)) = (cur_col, f.kind.column_index())
                    && cc == fc
                    && (f.rect.x - cur.rect.x).abs() <= 40.0
                {
                    return true;
                }
                let fcx = f.rect.x + f.rect.width * 0.5;
                let overlap = (cur.rect.right().min(f.rect.right()) - cur.rect.x.max(f.rect.x)).max(0.0);
                overlap > cur.rect.width.min(f.rect.width) * 0.45
                    || (fcx - cur_cx).abs() <= 14.0
            })
            .collect();

        if backwards {
            candidates.sort_by(|a, b| b.rect.y.total_cmp(&a.rect.y));
        } else {
            candidates.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y));
        }
        candidates.into_iter().next()
    }
}

/// Analyze a page's AcroForm widgets, vector line segments/boxes, and extracted text
/// to build a unified, column-aware `PageFormLayout`.
pub fn analyze_page_form(
    page: PageIndex,
    page_size: PageSize,
    segments: &[VectorSegment],
    boxes: &[VectorBox],
    page_text: Option<&PageText>,
    acro_fields: Vec<FormField>,
) -> PageFormLayout {
    let has_acro_widgets = !acro_fields.is_empty();
    let mut fields = acro_fields;

    // 1. Expand boxes into horizontal and vertical segments as well for table grid solving.
    let mut h_segs: Vec<(f32, f32, f32)> = Vec::new(); // (y, x1, x2)
    let mut v_segs: Vec<(f32, f32, f32)> = Vec::new(); // (x, y1, y2)

    for s in segments {
        let dx = (s.x2 - s.x1).abs();
        let dy = (s.y2 - s.y1).abs();
        if dy <= 2.5 && dx >= 10.0 {
            h_segs.push(((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2)));
        } else if dx <= 2.5 && dy >= 5.5 {
            v_segs.push(((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2)));
        }
    }

    // 1b. Detect open-top & bordered Comb Fields (e.g., V-number, Date of birth DD|MM|YYYY)
    // and horizontal runs of adjacent closed comb boxes before classifying standalone checkboxes.
    detect_comb_fields_and_open_columns(page, &h_segs, &v_segs, boxes, page_text, &mut fields);

    let shading = shaded_backgrounds(boxes, page_text);

    // 2. Detect flat checkboxes and radio circles from small vector boxes.
    let mut flat_checkbox_rects: Vec<PageRect> = Vec::new();
    for (box_idx, b) in boxes.iter().enumerate() {
        let r = b.rect;
        if shading[box_idx] {
            continue;
        }
        if (5.5..=26.0).contains(&r.width)
            && (5.5..=26.0).contains(&r.height)
            && (b.is_stroked || b.is_light_fill)
        {
            let aspect = r.width / r.height.max(0.1);
            if (0.68..=1.45).contains(&aspect)
                && !overlaps_any(&fields, r, 0.35)
                && !flat_checkbox_rects.iter().any(|existing| rect_iou(*existing, r) > 0.45)
            {
                let checked = is_box_marked(r, segments, boxes, page_text);
                flat_checkbox_rects.push(r);
                fields.push(FormField {
                    id: 0,
                    page,
                    rect: r,
                    source: FormFieldSource::DetectedFlat,
                    kind: if b.is_round {
                        FormFieldKind::RadioButton { checked }
                    } else {
                        FormFieldKind::CheckBox { checked }
                    },
                    name: if b.is_round {
                        "Radio Button".to_string()
                    } else {
                        "Checkbox".to_string()
                    },
                    font_size_pt: 11.0,
                    read_only: false,
                });
            }
        } else if r.width >= 20.0 && r.height >= 10.0 && (b.is_stroked || b.is_light_fill) {
            // Treat larger rectangles as table/box borders for grid solving.
            h_segs.push((r.y, r.x, r.right()));
            h_segs.push((r.bottom(), r.x, r.right()));
            v_segs.push((r.x, r.y, r.bottom()));
            v_segs.push((r.right(), r.y, r.bottom()));
        }
    }

    // 2b. Assemble checkboxes drawn from 4 separate short line segments.
    let short_h: Vec<(f32, f32, f32)> = segments
        .iter()
        .filter_map(|s| {
            let dx = (s.x2 - s.x1).abs();
            let dy = (s.y2 - s.y1).abs();
            if dy <= 1.8 && (5.5..=26.0).contains(&dx) {
                Some(((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2)))
            } else {
                None
            }
        })
        .collect();
    let short_v: Vec<(f32, f32, f32)> = segments
        .iter()
        .filter_map(|s| {
            let dx = (s.x2 - s.x1).abs();
            let dy = (s.y2 - s.y1).abs();
            if dx <= 1.8 && (5.5..=26.0).contains(&dy) {
                Some(((s.x1 + s.x2) * 0.5, s.y1.min(s.y2), s.y1.max(s.y2)))
            } else {
                None
            }
        })
        .collect();
    let seg_tol = 2.2_f32;
    for i in 0..short_h.len() {
        let (yt, xl, xr) = short_h[i];
        let w = xr - xl;
        for &(yb, xl2, xr2) in &short_h[i + 1..] {
            let h = yb - yt;
            if h < 5.5
                || h > 26.0
                || (xl - xl2).abs() > seg_tol
                || (xr - xr2).abs() > seg_tol
            {
                continue;
            }
            let aspect = w / h.max(0.1);
            if !(0.68..=1.45).contains(&aspect) {
                continue;
            }
            let has_l = short_v.iter().any(|&(vx, vy1, vy2)| {
                (vx - xl).abs() <= seg_tol && (vy1 - yt).abs() <= seg_tol && (vy2 - yb).abs() <= seg_tol
            });
            let has_r = short_v.iter().any(|&(vx, vy1, vy2)| {
                (vx - xr).abs() <= seg_tol && (vy1 - yt).abs() <= seg_tol && (vy2 - yb).abs() <= seg_tol
            });
            if has_l && has_r {
                let r = PageRect::new(xl, yt, w, h);
                if !overlaps_any(&fields, r, 0.35)
                    && !flat_checkbox_rects.iter().any(|existing| rect_iou(*existing, r) > 0.45)
                {
                    let checked = is_box_marked(r, segments, boxes, page_text);
                    flat_checkbox_rects.push(r);
                    fields.push(FormField {
                        id: 0,
                        page,
                        rect: r,
                        source: FormFieldSource::DetectedFlat,
                        kind: FormFieldKind::CheckBox { checked },
                        name: "Checkbox".to_string(),
                        font_size_pt: 11.0,
                        read_only: false,
                    });
                }
            }
        }
    }

    // 3. Detect Unicode ballot boxes, radio circles, and ASCII `[ ]` / `( )` controls in text.
    if let Some(pt) = page_text {
        let chars = &pt.chars;
        for i in 0..chars.len() {
            let c = chars[i];
            // Wingdings symbols come through as private-use code points. Require them to
            // stand alone so letters from other symbol fonts are not mistaken for boxes.
            let standalone = (i == 0 || is_gap_between(&chars[i - 1], &c))
                && chars.get(i + 1).is_none_or(|n| is_gap_between(&c, n));
            let is_symbol_unchecked =
                standalone && matches!(c.ch, '\u{F06F}' | '\u{F071}' | '\u{F072}' | '\u{F0A8}' | '\u{F0A3}');
            let is_symbol_checked = standalone && matches!(c.ch, '\u{F078}' | '\u{F0FD}' | '\u{F0FE}');
            let is_ballot_unchecked = is_symbol_unchecked || matches!(
                c.ch,
                '\u{2610}' | '\u{25A1}' | '\u{25A2}' | '\u{25FB}' | '\u{2B1C}' | '\u{25AB}'
                    | '\u{274F}' | '\u{2750}' | '\u{2751}' | '\u{2752}' | '\u{274D}'
            );
            let is_ballot_checked = is_symbol_checked || matches!(c.ch, '\u{2611}' | '\u{2612}');
            let is_radio_unchecked = matches!(c.ch, '\u{25CB}' | '\u{25EF}' | '\u{26AA}' | '\u{25CE}');
            let is_radio_checked = matches!(c.ch, '\u{25C9}' | '\u{1F518}');

            let detected: Option<(PageRect, bool, bool)> = if (is_ballot_unchecked
                || is_ballot_checked
                || is_radio_unchecked
                || is_radio_checked)
                && c.rect.width >= 3.0
                && c.rect.height >= 3.0
            {
                let side = c.rect.width.max(c.rect.height).clamp(8.0, 20.0);
                let rect = PageRect::new(
                    c.rect.x + (c.rect.width - side) * 0.5,
                    c.rect.y + (c.rect.height - side) * 0.5,
                    side,
                    side,
                );
                let is_round = is_radio_unchecked || is_radio_checked;
                let checked = is_ballot_checked
                    || is_radio_checked
                    || is_box_marked(rect, segments, boxes, page_text);
                Some((rect, is_round, checked))
            } else if c.ch == '[' || c.ch == '(' {
                let close = if c.ch == '[' { ']' } else { ')' };
                let is_round = c.ch == '(';
                let match_end = if i + 1 < chars.len() && chars[i + 1].ch == close {
                    Some((i + 1, false))
                } else if i + 2 < chars.len() && chars[i + 2].ch == close {
                    let mid = chars[i + 1].ch;
                    if mid == ' ' {
                        Some((i + 2, false))
                    } else if matches!(mid, 'x' | 'X' | '✓' | '✔' | '✗' | '✘' | '•' | '●') {
                        Some((i + 2, true))
                    } else {
                        None
                    }
                } else if i + 3 < chars.len()
                    && chars[i + 1].ch == ' '
                    && chars[i + 2].ch == ' '
                    && chars[i + 3].ch == close
                {
                    Some((i + 3, false))
                } else {
                    None
                };
                match_end.and_then(|(ei, checked)| {
                    let r = c.rect.union(chars[ei].rect);
                    if r.width >= 6.0 && r.width <= 30.0 && r.height >= 6.0 {
                        Some((r, is_round, checked || is_box_marked(r, segments, boxes, page_text)))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some((r, is_round, checked)) = detected
                && !overlaps_any(&fields, r, 0.35)
                && !flat_checkbox_rects.iter().any(|existing| rect_iou(*existing, r) > 0.4)
            {
                flat_checkbox_rects.push(r);
                fields.push(FormField {
                    id: 0,
                    page,
                    rect: r,
                    source: FormFieldSource::DetectedFlat,
                    kind: if is_round {
                        FormFieldKind::RadioButton { checked }
                    } else {
                        FormFieldKind::CheckBox { checked }
                    },
                    name: if is_round {
                        "Radio Button".to_string()
                    } else {
                        "Checkbox".to_string()
                    },
                    font_size_pt: 11.0,
                    read_only: false,
                });
            }
        }
    }

    // 4. Reconstruct ruled table grids from clustered horizontal & vertical segments.
    let mut ruled_cells: Vec<PageRect> = Vec::new();
    let table_v_segs: Vec<(f32, f32, f32)> = v_segs
        .iter()
        .copied()
        .filter(|&(_, y1, y2)| (y2 - y1) >= 10.0)
        .collect();
    let table_h_segs: Vec<(f32, f32, f32)> = h_segs
        .iter()
        .copied()
        .filter(|&(_, x1, x2)| (x2 - x1) >= 24.0)
        .collect();
    let xs = cluster_coords(table_v_segs.iter().map(|s| s.0), 3.5);
    let ys = cluster_coords(table_h_segs.iter().map(|s| s.0), 3.5);

    if xs.len() >= 2 && ys.len() >= 2 {
        let mut cell_candidates: Vec<(usize, usize, PageRect)> = Vec::new();
        for r_idx in 0..(ys.len() - 1) {
            let y_top = ys[r_idx];
            let y_bot = ys[r_idx + 1];
            let ch = y_bot - y_top;
            if !(10.0..=160.0).contains(&ch) {
                continue;
            }
            // Only split this row band along vertical lines that actually span the band.
            let row_xs: Vec<f32> = xs
                .iter()
                .copied()
                .filter(|&x| has_v_coverage(&table_v_segs, x, y_top, y_bot, 4.0))
                .collect();
            for c_idx in 0..row_xs.len().saturating_sub(1) {
                let x_l = row_xs[c_idx];
                let x_r = row_xs[c_idx + 1];
                let cw = x_r - x_l;
                if cw < 16.0 || cw > page_size.width_pt * 0.98 {
                    continue;
                }
                let has_top = has_h_coverage(&table_h_segs, y_top, x_l, x_r, 4.0);
                let has_bot = has_h_coverage(&table_h_segs, y_bot, x_l, x_r, 4.0);
                if has_top && has_bot {
                    let rect = PageRect::new(x_l, y_top, cw, ch);
                    let global_c = xs
                        .iter()
                        .position(|&gx| (gx - x_l).abs() <= 4.0)
                        .unwrap_or(c_idx);
                    cell_candidates.push((r_idx, global_c, rect));
                }
            }
        }

        // Normalize row and column indices onto compact 0..M / 0..N axes.
        let mut active_rows: Vec<usize> = cell_candidates.iter().map(|c| c.0).collect();
        active_rows.sort_unstable();
        active_rows.dedup();
        let mut active_cols: Vec<usize> = cell_candidates.iter().map(|c| c.1).collect();
        active_cols.sort_unstable();
        active_cols.dedup();
        let col_count = active_cols.len().max(1);

        for (raw_r, raw_c, rect) in cell_candidates {
            if fields
                .iter()
                .any(|f| {
                    (f.is_acro() || matches!(f.kind, FormFieldKind::CombField { .. }))
                        && rect_overlap_fraction(f.rect, rect) > 0.35
                })
            {
                continue;
            }
            let (existing_text, font_size_pt) = text_inside_rect(page_text, rect);
            // Small square table cells act as checkboxes (unless already holding a checkbox).
            let aspect = rect.width / rect.height.max(0.1);
            let is_mark_text = existing_text.is_empty()
                || (existing_text.chars().count() == 1
                    && existing_text.chars().all(is_mark_char));
            if (8.0..=26.0).contains(&rect.width)
                && (8.0..=26.0).contains(&rect.height)
                && (0.65..=1.55).contains(&aspect)
                && is_mark_text
            {
                if !overlaps_any(&fields, rect, 0.4) {
                    let checked = !existing_text.is_empty()
                        || is_box_marked(rect, segments, boxes, page_text);
                    fields.push(FormField {
                        id: 0,
                        page,
                        rect,
                        source: FormFieldSource::DetectedFlat,
                        kind: FormFieldKind::CheckBox { checked },
                        name: "Checkbox".to_string(),
                        font_size_pt: 11.0,
                        read_only: false,
                    });
                }
                continue;
            }
            if rect.width <= 26.0 && rect.height <= 26.0 && overlaps_any(&fields, rect, 0.4) {
                continue;
            }
            let row = active_rows.iter().position(|&v| v == raw_r).unwrap_or(0);
            let col = active_cols.iter().position(|&v| v == raw_c).unwrap_or(0);
            ruled_cells.push(rect);
            fields.push(FormField {
                id: 0,
                page,
                rect,
                source: FormFieldSource::DetectedFlat,
                kind: FormFieldKind::TableCell {
                    row,
                    col,
                    col_count,
                    existing_text,
                },
                name: format!("Row {} Col {}", row + 1, col + 1),
                font_size_pt,
                read_only: false,
            });
        }
    }

    // 5b. Detect underscore (`____`) and dotted (`.....`) blank lines in text.
    if let Some(pt) = page_text {
        detect_text_blank_lines(page, pt, &mut fields);
    }

    // 6. Standalone horizontal rules that are places to write.
    detect_rule_blank_lines(page, page_size, segments, boxes, &ruled_cells, page_text, &mut fields);

    // 6b. Borderless tables come last: they are guesses from text alignment, so drawn
    // lines and boxes take priority.
    if let Some(pt) = page_text {
        detect_borderless_columns(page, page_size, pt, &ruled_cells, &mut fields);
    }

    // 7. Sort in reading order.
    sort_into_rows(&mut fields, |f| f.rect);
    for (idx, f) in fields.iter_mut().enumerate() {
        f.id = idx as u32;
    }

    PageFormLayout {
        page,
        fields,
        has_acro_widgets,
        filled_rects: Vec::new(),
        loose_notes: Vec::new(),
        scan_px_per_pt: None,
        signatures: Vec::new(),
            shapes: Vec::new(),
            controls: Vec::new(),
            tables: Vec::new(),
    }
}

fn detect_borderless_columns(
    page: PageIndex,
    page_size: PageSize,
    pt: &PageText,
    ruled_cells: &[PageRect],
    fields: &mut Vec<FormField>,
) {
    let body_size = pt.body_font_size().clamp(8.0, 18.0);
    let gutter_min = (body_size * 1.6).max(16.0);

    // Group non-whitespace characters into visual rows.
    let mut rows: Vec<(f32, f32, Vec<usize>)> = Vec::new(); // (y_top, y_bot, char_indices)
    for (i, tc) in pt.chars.iter().enumerate() {
        if tc.ch.is_whitespace() || tc.ch.is_control() || tc.rect.width <= 0.0 || tc.rect.height <= 0.0 {
            continue;
        }
        if ruled_cells
            .iter()
            .any(|cr| cr.contains(PagePoint::new(tc.rect.x + tc.rect.width * 0.5, tc.rect.y + tc.rect.height * 0.5)))
        {
            continue;
        }
        let cy = tc.rect.y + tc.rect.height * 0.5;
        if let Some(row) = rows.iter_mut().find(|(yt, yb, _)| {
            let my = (*yt + *yb) * 0.5;
            (cy - my).abs() <= tc.rect.height.max(*yb - *yt).max(6.0) * 0.55
        }) {
            row.0 = row.0.min(tc.rect.y);
            row.1 = row.1.max(tc.rect.bottom());
            row.2.push(i);
        } else {
            rows.push((tc.rect.y, tc.rect.bottom(), vec![i]));
        }
    }

    // Split each row into horizontal spans separated by wide gutters.
    #[derive(Clone)]
    struct RowSpan {
        x: f32,
        right: f32,
        text: String,
        font_size: f32,
    }
    let mut multi_rows: Vec<(f32, f32, Vec<RowSpan>)> = Vec::new();
    for (yt, yb, mut idxs) in rows {
        idxs.sort_by(|&a, &b| pt.chars[a].rect.x.total_cmp(&pt.chars[b].rect.x));
        let mut spans: Vec<RowSpan> = Vec::new();
        for ci in idxs {
            let tc = &pt.chars[ci];
            if let Some(last) = spans.last_mut() {
                let gap = tc.rect.x - last.right;
                if gap <= gutter_min {
                    if gap > tc.font_size.max(6.0) * 0.22 {
                        last.text.push(' ');
                    }
                    last.text.push(tc.ch);
                    last.right = last.right.max(tc.rect.right());
                    continue;
                }
            }
            spans.push(RowSpan {
                x: tc.rect.x,
                right: tc.rect.right(),
                text: tc.ch.to_string(),
                font_size: tc.font_size.clamp(6.0, 36.0),
            });
        }
        if spans.len() >= 2 {
            multi_rows.push((yt, yb, spans));
        }
    }
    if multi_rows.len() < 2 {
        return;
    }

    // Cluster column X starts appearing in >= 2 multi-span rows.
    let mut all_starts: Vec<f32> = multi_rows
        .iter()
        .flat_map(|(_, _, spans)| spans.iter().map(|s| s.x))
        .collect();
    all_starts.sort_by(|a, b| a.total_cmp(b));
    let mut col_clusters: Vec<(f32, usize)> = Vec::new();
    for x in all_starts {
        if let Some((mean, count)) = col_clusters.last_mut()
            && (x - *mean).abs() <= 14.0
        {
            *mean = (*mean * *count as f32 + x) / (*count + 1) as f32;
            *count += 1;
        } else {
            col_clusters.push((x, 1));
        }
    }
    let col_xs: Vec<f32> = col_clusters
        .into_iter()
        .filter(|&(_, cnt)| cnt >= 2)
        .map(|(x, _)| x)
        .collect();
    if col_xs.len() < 2 {
        return;
    }

    let max_right = multi_rows
        .iter()
        .flat_map(|(_, _, spans)| spans.iter().map(|s| s.right))
        .fold(0.0_f32, f32::max)
        .min(page_size.width_pt - 8.0);
    let col_count = col_xs.len();
    let cell_bounds = |c_idx: usize| {
        let cx = col_xs[c_idx];
        let right = if c_idx + 1 < col_count {
            (col_xs[c_idx + 1] - 4.0).max(cx + 18.0)
        } else {
            max_right.max(cx + 48.0)
        };
        (cx, right)
    };
    let has_span = |spans: &[RowSpan], c_idx: usize| {
        let (cx, right) = cell_bounds(c_idx);
        spans.iter().any(|s| s.x >= cx - 14.0 && s.x < right - 2.0)
    };
    // Unrelated text often lines up by chance. Only a column that is mostly filled is
    // a real column, so only there is a gap a blank to fill in.
    let mostly_filled: Vec<bool> = (0..col_count)
        .map(|c| {
            let filled = multi_rows.iter().filter(|(_, _, spans)| has_span(spans, c)).count();
            filled as f32 >= multi_rows.len() as f32 * 0.6
        })
        .collect();
    // ... and the gap must sit next to a row of the same table, not across the page.
    let near_filled_row = |c_idx: usize, y_top: f32| {
        multi_rows.iter().any(|(yt, _, spans)| {
            let dy = (yt - y_top).abs();
            dy > 1.0 && dy <= body_size * 3.5 && has_span(spans, c_idx)
        })
    };

    for (row_idx, (yt, yb, spans)) in multi_rows.iter().enumerate() {
        let h = (*yb - *yt).max(12.0) + 4.0;
        let y = (*yt - 2.0).max(0.0);
        for (c_idx, &cx) in col_xs.iter().enumerate() {
            let (_, right_edge) = cell_bounds(c_idx);
            let rect = PageRect::new(cx, y, right_edge - cx, h);
            if overlaps_any(fields, rect, 0.35) {
                continue;
            }
            let matching_span = spans
                .iter()
                .find(|s| s.x >= cx - 14.0 && s.x < right_edge - 2.0);
            let (existing_text, font_size_pt) = match matching_span {
                Some(s) => (s.text.trim().to_string(), s.font_size),
                None => {
                    let blank = mostly_filled[c_idx]
                        && has_span(spans, 0)
                        && near_filled_row(c_idx, *yt)
                        && text_inside_rect(Some(pt), rect).0.is_empty();
                    if !blank {
                        continue;
                    }
                    (String::new(), body_size)
                }
            };
            fields.push(FormField {
                id: 0,
                page,
                rect,
                source: FormFieldSource::DetectedFlat,
                kind: FormFieldKind::TableCell {
                    row: row_idx,
                    col: c_idx,
                    col_count,
                    existing_text,
                },
                name: format!("Col {} Row {}", c_idx + 1, row_idx + 1),
                font_size_pt,
                read_only: false,
            });
        }
    }
}

fn is_gap_between(a: &crate::document::TextChar, b: &crate::document::TextChar) -> bool {
    a.ch.is_whitespace()
        || b.ch.is_whitespace()
        || a.ch.is_control()
        || b.ch.is_control()
        || b.rect.x - a.rect.right() > 1.5
        || b.rect.x < a.rect.x
}

/// The run of text on one line containing `idx`, ending at column-sized gaps.
fn text_run_around(chars: &[crate::document::TextChar], idx: usize) -> (PageRect, String, f32) {
    let size = chars[idx].font_size.clamp(5.0, 36.0);
    let mid = |i: usize| chars[i].rect.y + chars[i].rect.height * 0.5;
    let joins = |a: usize, b: usize| {
        let gap = chars[b].rect.x - chars[a].rect.right();
        !chars[b].ch.is_control()
            && !chars[a].ch.is_control()
            && (mid(a) - mid(b)).abs() <= size * 0.5
            && (-size..=size * 1.2).contains(&gap)
    };
    let (mut lo, mut hi) = (idx, idx);
    while lo > 0 && joins(lo - 1, lo) {
        lo -= 1;
    }
    while hi + 1 < chars.len() && joins(hi, hi + 1) {
        hi += 1;
    }
    while lo < idx && chars[lo].ch.is_whitespace() {
        lo += 1;
    }
    while hi > idx && chars[hi].ch.is_whitespace() {
        hi -= 1;
    }
    let rect = chars[lo + 1..=hi]
        .iter()
        .filter(|c| c.rect.width > 0.0)
        .fold(chars[lo].rect, |r, c| r.union(c.rect));
    (rect, chars[lo..=hi].iter().map(|c| c.ch).collect(), size)
}

/// Marks unstroked light fills that are backgrounds behind printed text rather than
/// input boxes. Word processors shade a paragraph as a stack of strips, so an empty
/// strip touching one with text is background too.
fn shaded_backgrounds(boxes: &[VectorBox], page_text: Option<&PageText>) -> Vec<bool> {
    let fill_only: Vec<bool> = boxes
        .iter()
        .map(|b| b.is_light_fill && !b.is_stroked)
        .collect();
    let mut shaded: Vec<bool> = boxes
        .iter()
        .zip(&fill_only)
        .map(|(b, fill)| *fill && !text_inside_rect(page_text, b.rect).0.is_empty())
        .collect();
    let mut queue: Vec<usize> = (0..boxes.len()).filter(|&i| shaded[i]).collect();
    while let Some(i) = queue.pop() {
        let a = boxes[i].rect;
        for j in 0..boxes.len() {
            let b = boxes[j].rect;
            let same_column = (a.x - b.x).abs() <= 3.0 && (a.right() - b.right()).abs() <= 3.0;
            let touching = (a.bottom() - b.y).abs() <= 1.5 || (b.bottom() - a.y).abs() <= 1.5;
            if fill_only[j] && !shaded[j] && same_column && touching {
                shaded[j] = true;
                queue.push(j);
            }
        }
    }
    shaded
}

/// Finds horizontal rules meant to be written on, leaving out section separators,
/// table borders, and underlined text.
#[allow(clippy::too_many_arguments)]
fn detect_rule_blank_lines(
    page: PageIndex,
    page_size: PageSize,
    segments: &[VectorSegment],
    boxes: &[VectorBox],
    ruled_cells: &[PageRect],
    page_text: Option<&PageText>,
    fields: &mut Vec<FormField>,
) {
    let raw: Vec<(f32, f32, f32)> = segments
        .iter()
        .filter(|s| (s.y2 - s.y1).abs() <= 2.5 && (s.x2 - s.x1).abs() > 0.0)
        .map(|s| ((s.y1 + s.y2) * 0.5, s.x1.min(s.x2), s.x1.max(s.x2)))
        .collect();
    let rules: Vec<(f32, f32, f32)> = merge_h_segments(&raw)
        .into_iter()
        .filter(|(_, x1, x2)| x2 - x1 >= 24.0)
        .collect();
    let glyphs: Vec<PageRect> = page_text
        .map_or(&[][..], |t| &t.chars)
        .iter()
        .filter(|c| !c.ch.is_whitespace() && !c.ch.is_control() && c.ch != '_' && c.rect.width > 0.0)
        .map(|c| c.rect)
        .collect();
    let content = glyphs
        .iter()
        .map(|r| (r.x, r.right()))
        .chain(rules.iter().map(|&(_, x1, x2)| (x1, x2)))
        .reduce(|(l, r), (x1, x2)| (l.min(x1), r.max(x2)))
        .map_or(0.0, |(l, r)| r - l)
        .max(page_size.width_pt * 0.7);
    let is_full_width = |x1: f32, x2: f32| x2 - x1 >= content * 0.85;
    let h_overlap = |r: PageRect, x1: f32, x2: f32| {
        (r.right().min(x2) - r.x.max(x1)).max(0.0) >= (x2 - x1) * 0.5
    };

    for &(y, x1, x2) in &rules {
        // Text sitting on the rule with the same extent: it is an underline.
        let on_rule = glyphs
            .iter()
            .filter(|r| r.right() > x1 && r.x < x2 && r.y < y - 3.0 && r.bottom() > y - 4.0)
            .fold(None, |acc: Option<(f32, f32)>, r| {
                Some(acc.map_or((r.x, r.right()), |(l, rt)| (l.min(r.x), rt.max(r.right()))))
            });
        if on_rule.is_some_and(|(l, r)| (l - x1).abs() <= 2.5 && (r - x2).abs() <= 4.0) {
            continue;
        }
        let is_border = ruled_cells
            .iter()
            .copied()
            .chain(boxes.iter().map(|b| b.rect).filter(|r| r.height >= 5.5 && r.width >= 20.0))
            .any(|r| ((r.y - y).abs() <= 3.0 || (r.bottom() - y).abs() <= 3.0) && h_overlap(r, x1, x2));
        if is_border {
            continue;
        }
        if is_full_width(x1, x2) {
            // A page-wide rule is a separator unless a label leads into it, it is one of
            // several evenly ruled writing lines, or it stands alone below a prompt with
            // room left to write. Separators repeat, or sit close under their text.
            let has_label = glyphs.iter().any(|r| {
                r.right() <= x1 + 2.0 && x1 - r.right() <= 30.0 && r.y < y && r.bottom() > y - 8.0
            });
            let has_sibling = rules.iter().any(|&(oy, ox1, ox2)| {
                let gap = (oy - y).abs();
                (14.0..=42.0).contains(&gap)
                    && (ox1 - x1).abs() <= 3.0
                    && (ox2 - x2).abs() <= 3.0
                    && !glyphs.iter().any(|r| {
                        let cy = r.y + r.height * 0.5;
                        cy > y.min(oy) && cy < y.max(oy)
                    })
            });
            let repeats = rules.iter().any(|&(oy, ox1, ox2)| {
                (oy - y).abs() > 3.0 && (ox1 - x1).abs() <= 3.0 && (ox2 - x2).abs() <= 3.0
            });
            // Text already typed on the rule starts at the fill inset. It is the entry, not
            // a paragraph the rule closes off.
            let has_entry = on_rule
                .is_some_and(|(l, _)| (l - x1 - crate::fill_text::FILL_INSET_PT).abs() <= 1.2);
            let text_above = glyphs
                .iter()
                .filter(|r| !has_entry || r.bottom() < y - 14.0)
                .filter(|r| r.right() > x1 && r.x < x2 && r.y < y)
                .map(|r| r.bottom())
                .fold(f32::NEG_INFINITY, f32::max);
            let in_body = y > page_size.height_pt * 0.12 && y < page_size.height_pt * 0.93;
            let stands_alone = !repeats && in_body && (20.0..=60.0).contains(&(y - text_above));
            if !has_label && !has_sibling && !stands_alone {
                continue;
            }
        }
        // Stand 16pt above the rule, but stay clear of the printed line above it.
        let top = glyphs
            .iter()
            .filter(|r| r.right() > x1 && r.x < x2 && r.y + r.height * 0.5 < y - 11.0)
            .map(|r| r.bottom())
            .filter(|b| *b < y - 9.0)
            .fold((y - 16.0).max(0.0), f32::max);
        let rect = PageRect::new(x1, top, x2 - x1, y - top);
        if overlaps_any(fields, rect, 0.30) {
            continue;
        }
        let (existing_text, font_size_pt) = text_inside_rect(page_text, rect);
        fields.push(FormField {
            id: 0,
            page,
            rect,
            source: FormFieldSource::DetectedFlat,
            kind: FormFieldKind::BlankLine { existing_text },
            name: "Field Line".to_string(),
            font_size_pt,
            read_only: false,
        });
    }
}

fn cluster_coords(iter: impl Iterator<Item = f32>, tol: f32) -> Vec<f32> {
    let mut vals: Vec<f32> = iter.collect();
    vals.sort_by(|a, b| a.total_cmp(b));
    let mut clusters: Vec<(f32, usize)> = Vec::new();
    for v in vals {
        if let Some((mean, cnt)) = clusters.last_mut()
            && (v - *mean).abs() <= tol
        {
            *mean = (*mean * *cnt as f32 + v) / (*cnt + 1) as f32;
            *cnt += 1;
        } else {
            clusters.push((v, 1));
        }
    }
    clusters.into_iter().map(|(v, _)| v).collect()
}

/// Length of `lo..hi` covered by the spans, counting overlapping spans once.
fn covered_length(spans: impl Iterator<Item = (f32, f32)>, lo: f32, hi: f32) -> f32 {
    let mut spans: Vec<(f32, f32)> = spans
        .map(|(a, b)| (a.max(lo), b.min(hi)))
        .filter(|(a, b)| b > a)
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut end = lo;
    let mut covered = 0.0;
    for (a, b) in spans {
        covered += (b - a.max(end)).max(0.0);
        end = end.max(b);
    }
    covered
}

fn has_h_coverage(h_segs: &[(f32, f32, f32)], y: f32, x_l: f32, x_r: f32, tol: f32) -> bool {
    let span = (x_r - x_l).max(1.0);
    let on_line = h_segs.iter().filter(|s| (s.0 - y).abs() <= tol).map(|s| (s.1, s.2));
    let covered = covered_length(on_line, x_l, x_r);
    covered >= span * 0.65
}

fn has_v_coverage(v_segs: &[(f32, f32, f32)], x: f32, y_t: f32, y_b: f32, tol: f32) -> bool {
    let span = (y_b - y_t).max(1.0);
    let on_line = v_segs.iter().filter(|s| (s.0 - x).abs() <= tol).map(|s| (s.1, s.2));
    let covered = covered_length(on_line, y_t, y_b);
    covered >= span * 0.65
}

fn text_inside_rect(page_text: Option<&PageText>, rect: PageRect) -> (String, f32) {
    let Some(pt) = page_text else {
        return (String::new(), 11.0);
    };
    let mut idxs: Vec<usize> = Vec::new();
    let mut sizes: Vec<f32> = Vec::new();
    for (i, tc) in pt.chars.iter().enumerate() {
        if tc.ch.is_control() {
            continue;
        }
        let cx = tc.rect.x + tc.rect.width * 0.5;
        let cy = tc.rect.y + tc.rect.height * 0.5;
        if rect.contains(PagePoint::new(cx, cy)) {
            idxs.push(i);
            if !tc.ch.is_whitespace() && tc.font_size.is_finite() && tc.font_size > 2.0 {
                sizes.push(tc.font_size);
            }
        }
    }
    if idxs.is_empty() {
        return (String::new(), 11.0);
    }
    let mut out = String::new();
    let mut prev_right: Option<f32> = None;
    let mut prev_mid_y: Option<f32> = None;
    for i in idxs {
        let tc = &pt.chars[i];
        let mid_y = tc.rect.y + tc.rect.height * 0.5;
        if let (Some(pr), Some(py)) = (prev_right, prev_mid_y) {
            if (mid_y - py).abs() > tc.rect.height.max(8.0) * 0.7 {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push(' ');
                }
            } else if tc.rect.x - pr > tc.font_size.max(6.0) * 0.25 && !tc.ch.is_whitespace() && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push(tc.ch);
        prev_right = Some(tc.rect.right());
        prev_mid_y = Some(mid_y);
    }
    let font_size = if sizes.is_empty() {
        11.0
    } else {
        sizes.sort_by(|a, b| a.total_cmp(b));
        sizes[sizes.len() / 2].clamp(7.0, 28.0)
    };
    (out.trim().to_string(), font_size)
}

/// Sort top to bottom, and left to right among items that share a row.
fn sort_into_rows<T>(items: &mut [T], rect: impl Fn(&T) -> PageRect) {
    let middle = |t: &T| rect_center(rect(t)).y;
    items.sort_by(|a, b| middle(a).total_cmp(&middle(b)));
    // Rows are cut first and then sorted. Comparing two items by "same row or not" is no
    // consistent order when rows overlap, and the standard sort panics on that.
    let mut rest = items;
    while let Some(first) = rest.first() {
        let limit = middle(first) + rect(first).height.max(10.0) * 0.65;
        let end = rest.iter().position(|t| middle(t) > limit).unwrap_or(rest.len());
        let (row, below) = rest.split_at_mut(end.max(1));
        row.sort_by(|a, b| rect(a).x.total_cmp(&rect(b).x));
        rest = below;
    }
}

fn rect_center(r: PageRect) -> PagePoint {
    PagePoint::new(r.x + r.width * 0.5, r.y + r.height * 0.5)
}

fn intersection_area(a: PageRect, b: PageRect) -> f32 {
    let w = a.right().min(b.right()) - a.x.max(b.x);
    let h = a.bottom().min(b.bottom()) - a.y.max(b.y);
    w.max(0.0) * h.max(0.0)
}

fn rect_overlap_fraction(a: PageRect, b: PageRect) -> f32 {
    let inter = intersection_area(a, b);
    let min_area = (a.width * a.height).min(b.width * b.height).max(1.0);
    inter / min_area
}

fn rect_iou(a: PageRect, b: PageRect) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = (a.width * a.height) + (b.width * b.height) - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

fn merge_h_segments(h_segs: &[(f32, f32, f32)]) -> Vec<(f32, f32, f32)> {
    let mut sorted = h_segs.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f32, f32, f32)> = Vec::new();
    for (y, x1, x2) in sorted {
        if let Some(last) = merged
            .iter_mut()
            .rev()
            .take(8)
            .find(|m| (m.0 - y).abs() <= 2.0 && x1 <= m.2 + 2.5 && x2 >= m.1 - 2.5)
        {
            last.0 = (last.0 + y) * 0.5;
            last.1 = last.1.min(x1);
            last.2 = last.2.max(x2);
        } else {
            merged.push((y, x1, x2));
        }
    }
    merged
}

fn merge_v_segments(v_segs: &[(f32, f32, f32)]) -> Vec<(f32, f32, f32)> {
    let mut sorted = v_segs.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f32, f32, f32)> = Vec::new();
    for (x, y1, y2) in sorted {
        if let Some(last) = merged
            .iter_mut()
            .rev()
            .take(8)
            .find(|m| (m.0 - x).abs() <= 2.0 && y1 <= m.2 + 2.5 && y2 >= m.1 - 2.5)
        {
            last.0 = (last.0 + x) * 0.5;
            last.1 = last.1.min(y1);
            last.2 = last.2.max(y2);
        } else {
            merged.push((x, y1, y2));
        }
    }
    merged
}

fn union_rects(rects: &[PageRect]) -> PageRect {
    let mut out = rects[0];
    for &r in &rects[1..] {
        out = out.union(r);
    }
    out
}

fn comb_text_inside_rects(page_text: Option<&PageText>, cell_rects: &[PageRect]) -> (String, f32) {
    let Some(pt) = page_text else {
        return (String::new(), 11.0);
    };
    let mut out = String::with_capacity(cell_rects.len());
    let mut sizes = Vec::new();
    for &cr in cell_rects {
        let mut found: Option<char> = None;
        for tc in &pt.chars {
            if tc.ch.is_control() || tc.ch.is_whitespace() {
                continue;
            }
            let cx = tc.rect.x + tc.rect.width * 0.5;
            let cy = tc.rect.y + tc.rect.height * 0.5;
            if cr.contains(PagePoint::new(cx, cy)) {
                found = Some(tc.ch);
                if tc.font_size.is_finite() && tc.font_size > 2.0 {
                    sizes.push(tc.font_size);
                }
                break;
            }
        }
        out.push(found.unwrap_or(' '));
    }
    let font_size = if sizes.is_empty() {
        11.0
    } else {
        sizes.sort_by(|a, b| a.total_cmp(b));
        sizes[sizes.len() / 2].clamp(8.0, 22.0)
    };
    (out.trim_end().to_string(), font_size)
}

fn is_uniform_comb_run(widths: &[f32]) -> bool {
    if widths.len() < 3 {
        return false;
    }
    let mut min_w = f32::INFINITY;
    let mut max_w = 0.0_f32;
    for &w in widths {
        if !(7.0..=36.0).contains(&w) {
            return false;
        }
        min_w = min_w.min(w);
        max_w = max_w.max(w);
    }
    max_w <= min_w * 1.65
}

fn detect_comb_fields_and_open_columns(
    page: PageIndex,
    raw_h_segs: &[(f32, f32, f32)],
    raw_v_segs: &[(f32, f32, f32)],
    boxes: &[VectorBox],
    page_text: Option<&PageText>,
    fields: &mut Vec<FormField>,
) {
    let h_merged = merge_h_segments(raw_h_segs);
    let v_merged = merge_v_segments(raw_v_segs);

    // Part A: Open-top & bordered comb rows anchored on merged horizontal baselines.
    for &(y_bot, hx1, hx2) in &h_merged {
        if hx2 - hx1 < 24.0 {
            continue;
        }
        let ticks: Vec<(f32, f32, f32)> = v_merged
            .iter()
            .copied()
            .filter(|&(vx, vy1, vy2)| {
                let h = vy2 - vy1;
                (5.5..=48.0).contains(&h)
                    && (vy2 - y_bot).abs() <= 4.0
                    && vx >= hx1 - 4.0
                    && vx <= hx2 + 4.0
            })
            .collect();
        if ticks.len() < 3 {
            continue;
        }
        let tick_xs = cluster_coords(ticks.iter().map(|t| t.0), 3.5);
        if tick_xs.len() < 3 {
            continue;
        }
        let mut tops: Vec<f32> = ticks.iter().map(|t| t.1).collect();
        tops.sort_by(|a, b| a.total_cmp(b));
        let med_top = tops[tops.len() / 2];
        let y_top = med_top.min(y_bot - 12.0).max(0.0);
        let slot_h = (y_bot - y_top).max(12.0);
        let has_top_bar = has_h_coverage(&h_merged, med_top, hx1, hx2, 4.0);

        let slot_count = tick_xs.len() - 1;
        let widths: Vec<f32> = (0..slot_count)
            .map(|i| tick_xs[i + 1] - tick_xs[i])
            .collect();
        let mut claimed = vec![false; slot_count];

        // Find contiguous uniform comb runs of >= 3 boxes.
        let mut i = 0;
        while i < slot_count {
            if !(7.0..=36.0).contains(&widths[i]) {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            let mut min_w = widths[i];
            let mut max_w = widths[i];
            while j < slot_count && (7.0..=36.0).contains(&widths[j]) {
                let nmin = min_w.min(widths[j]);
                let nmax = max_w.max(widths[j]);
                if nmax > nmin * 1.65 {
                    break;
                }
                min_w = nmin;
                max_w = nmax;
                j += 1;
            }
            if j - i >= 3 && is_uniform_comb_run(&widths[i..j]) {
                let cell_rects: Vec<PageRect> = (i..j)
                    .map(|k| PageRect::new(tick_xs[k], y_top, widths[k], slot_h))
                    .collect();
                let union = union_rects(&cell_rects);
                if !overlaps_any(fields, union, 0.35) {
                    let (existing_text, font_size_pt) =
                        comb_text_inside_rects(page_text, &cell_rects);
                    fields.push(FormField {
                        id: 0,
                        page,
                        rect: union,
                        source: FormFieldSource::DetectedFlat,
                        kind: FormFieldKind::CombField {
                            cell_rects,
                            existing_text,
                        },
                        name: format!("{} Boxes", j - i),
                        font_size_pt,
                        read_only: false,
                    });
                    for c in &mut claimed[i..j] {
                        *c = true;
                    }
                }
            }
            i = j;
        }

        // Open-top wider columns (e.g., | First | Last | City | with no top rule).
        if !has_top_bar {
            let wide_idxs: Vec<usize> = (0..slot_count)
                .filter(|&k| !claimed[k] && widths[k] >= 24.0)
                .collect();
            if wide_idxs.len() >= 2 {
                let col_count = wide_idxs.len();
                for (ci, &k) in wide_idxs.iter().enumerate() {
                    let rect = PageRect::new(tick_xs[k], y_top, widths[k], slot_h);
                    if overlaps_any(fields, rect, 0.35) {
                        continue;
                    }
                    let (existing_text, font_size_pt) = text_inside_rect(page_text, rect);
                    fields.push(FormField {
                        id: 0,
                        page,
                        rect,
                        source: FormFieldSource::DetectedFlat,
                        kind: FormFieldKind::TableCell {
                            row: 0,
                            col: ci,
                            col_count,
                            existing_text,
                        },
                        name: format!("Col {}", ci + 1),
                        font_size_pt,
                        read_only: false,
                    });
                }
            }
        }
    }

    // Part B: Horizontal runs of adjacent closed vector boxes ([ ][ ][ ][ ]).
    let mut row_groups: Vec<Vec<PageRect>> = Vec::new();
    for b in boxes {
        let r = b.rect;
        if b.is_round
            || !(b.is_stroked || b.is_light_fill)
            || !(7.0..=36.0).contains(&r.width)
            || !(8.0..=38.0).contains(&r.height)
        {
            continue;
        }
        if let Some(group) = row_groups.iter_mut().find(|g| {
            let ref_r = g[0];
            (ref_r.y - r.y).abs() <= 3.0 && (ref_r.height - r.height).abs() <= 3.0
        }) {
            group.push(r);
        } else {
            row_groups.push(vec![r]);
        }
    }
    for mut group in row_groups {
        if group.len() < 3 {
            continue;
        }
        group.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut i = 0;
        while i < group.len() {
            let mut j = i + 1;
            let mut min_w = group[i].width;
            let mut max_w = group[i].width;
            while j < group.len() {
                let gap = group[j].x - group[j - 1].right();
                let nmin = min_w.min(group[j].width);
                let nmax = max_w.max(group[j].width);
                if gap > 4.0 || gap < -2.5 || nmax > nmin * 1.65 {
                    break;
                }
                min_w = nmin;
                max_w = nmax;
                j += 1;
            }
            if j - i >= 3 {
                let cell_rects = group[i..j].to_vec();
                let union = union_rects(&cell_rects);
                if !overlaps_any(fields, union, 0.35) {
                    let (existing_text, font_size_pt) =
                        comb_text_inside_rects(page_text, &cell_rects);
                    fields.push(FormField {
                        id: 0,
                        page,
                        rect: union,
                        source: FormFieldSource::DetectedFlat,
                        kind: FormFieldKind::CombField {
                            cell_rects,
                            existing_text,
                        },
                        name: format!("{} Boxes", j - i),
                        font_size_pt,
                        read_only: false,
                    });
                }
            }
            i = j;
        }
    }
}

fn is_mark_char(ch: char) -> bool {
    matches!(
        ch,
        '✓' | '✔' | '✗' | '✘' | '×' | 'X' | 'x' | '•' | '●' | '◉'
    )
}

fn is_box_marked(
    r: PageRect,
    segments: &[VectorSegment],
    boxes: &[VectorBox],
    page_text: Option<&PageText>,
) -> bool {
    let pad = 1.0_f32;
    let padded = PageRect::new(r.x - pad, r.y - pad, r.width + pad * 2.0, r.height + pad * 2.0);
    let max_span = r.width.max(r.height) * 0.95;

    for s in segments {
        let dx = (s.x2 - s.x1).abs();
        let dy = (s.y2 - s.y1).abs();
        if dx > 1.5
            && dy > 1.5
            && dx <= max_span
            && dy <= max_span
            && padded.contains(PagePoint::new(s.x1, s.y1))
            && padded.contains(PagePoint::new(s.x2, s.y2))
        {
            return true;
        }
    }

    for b in boxes {
        if !b.is_light_fill
            && b.rect.width > 0.5
            && b.rect.height > 0.5
            && b.rect.width <= r.width * 0.85
            && b.rect.height <= r.height * 0.85
            && b.rect.x >= r.x - 0.5
            && b.rect.y >= r.y - 0.5
            && b.rect.right() <= r.right() + 0.5
            && b.rect.bottom() <= r.bottom() + 0.5
        {
            return true;
        }
    }

    if let Some(pt) = page_text {
        for tc in &pt.chars {
            if is_mark_char(tc.ch) {
                let cx = tc.rect.x + tc.rect.width * 0.5;
                let cy = tc.rect.y + tc.rect.height * 0.5;
                if r.contains(PagePoint::new(cx, cy)) {
                    return true;
                }
            }
        }
    }
    false
}

fn detect_text_blank_lines(page: PageIndex, pt: &PageText, fields: &mut Vec<FormField>) {
    let chars = &pt.chars;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i].ch;
        let min_run = if ch == '_' {
            3
        } else if ch == '.' {
            5
        } else {
            i += 1;
            continue;
        };
        let mut end = i + 1;
        let base_mid_y = chars[i].rect.y + chars[i].rect.height * 0.5;
        let base_h = chars[i].rect.height.max(6.0);
        while end < chars.len() && chars[end].ch == ch {
            let cur_mid_y = chars[end].rect.y + chars[end].rect.height * 0.5;
            let gap = chars[end].rect.x - chars[end - 1].rect.right();
            if (cur_mid_y - base_mid_y).abs() > base_h * 0.8 || gap > base_h * 1.2 {
                break;
            }
            end += 1;
        }
        if end - i >= min_run {
            let mut union = chars[i].rect;
            let mut fs = chars[i].font_size;
            for c in &chars[i + 1..end] {
                union = union.union(c.rect);
                if c.font_size.is_finite() && c.font_size > fs {
                    fs = c.font_size;
                }
            }
            let h = fs.clamp(8.0, 22.0).max(12.0) + 4.0;
            let y = (union.bottom() - h + 2.0).max(0.0);
            let rect = PageRect::new(union.x, y, union.width.max(20.0), h);
            if !overlaps_any(fields, rect, 0.30) {
                fields.push(FormField {
                    id: 0,
                    page,
                    rect,
                    source: FormFieldSource::DetectedFlat,
                    kind: FormFieldKind::BlankLine {
                        existing_text: String::new(),
                    },
                    name: "Field Line".to_string(),
                    font_size_pt: fs.clamp(8.0, 22.0),
                    read_only: false,
                });
            }
        }
        i = end;
    }
}

fn overlaps_any(fields: &[FormField], rect: PageRect, threshold: f32) -> bool {
    fields
        .iter()
        .any(|f| rect_overlap_fraction(f.rect, rect) >= threshold)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;

    fn make_text_chars(text: &str, start_x: f32, y: f32, size: f32) -> Vec<TextChar> {
        let mut x = start_x;
        text.chars()
            .map(|ch| {
                let w = size * 0.52;
                let tc = TextChar {
                    ch,
                    rect: PageRect::new(x, y, w, size),
                    font_size: size,
                    font_weight: 400,
                    is_hyphen: false,
                    is_generated: false,
                };
                x += w;
                tc
            })
            .collect()
    }

    #[test]
    fn detects_ruled_three_column_table_checkbox_and_navigation() {
        let xs = [50.0, 200.0, 350.0, 500.0];
        let ys = [100.0, 128.0, 156.0];
        let mut segs = Vec::new();
        for &y in &ys {
            segs.push(VectorSegment { x1: xs[0], y1: y, x2: xs[3], y2: y });
        }
        for &x in &xs {
            segs.push(VectorSegment { x1: x, y1: ys[0], x2: x, y2: ys[2] });
        }
        let boxes = vec![VectorBox::square(PageRect::new(50.0, 200.0, 12.0, 12.0))];
        let mut chars = Vec::new();
        chars.extend(make_text_chars("Name", 58.0, 108.0, 11.0));
        chars.extend(make_text_chars("Role", 208.0, 108.0, 11.0));
        chars.extend(make_text_chars("Status", 358.0, 108.0, 11.0));
        chars.extend(make_text_chars("Alice", 58.0, 136.0, 11.0));
        chars.extend(make_text_chars("Eng", 208.0, 136.0, 11.0));
        let pt = PageText::from_chars(chars);

        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &segs,
            &boxes,
            Some(&pt),
            Vec::new(),
        );

        let cells: Vec<&FormField> = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::TableCell { .. }))
            .collect();
        assert_eq!(cells.len(), 6, "expected 3x2=6 cells, got {}", cells.len());
        assert_eq!(cells[0].kind.current_text(), "Name");
        assert_eq!(cells[1].kind.current_text(), "Role");
        assert_eq!(cells[3].kind.current_text(), "Alice");
        assert_eq!(cells[4].kind.current_text(), "Eng");

        let cb = layout
            .fields
            .iter()
            .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
            .expect("checkbox detected");
        assert!((cb.rect.width - 12.0).abs() < 0.1);

        // Tab and Enter skip printed cells and the checkbox, landing on the blank.
        let blank = cells[5].id;
        assert_eq!(layout.next_field(cells[0].id, false, true).unwrap().id, blank);
        assert_eq!(layout.next_in_same_column(cells[2].id, false, true).unwrap().id, blank);
        assert!(layout.next_field(blank, false, true).is_none());
        assert!(layout.hit_test(PagePoint::new(60.0, 110.0), true).is_none());

        // A cell the user typed in stays reachable even though it now has text.
        let mut layout = layout.clone();
        layout.filled_rects.push(layout.fields[0].rect);
        assert_eq!(layout.next_field(blank, false, true).unwrap().kind.current_text(), "Name");
    }

    fn analyze(segs: &[VectorSegment], boxes: &[VectorBox], chars: Vec<TextChar>) -> PageFormLayout {
        analyze_page_form(
            PageIndex::new(0),
            PageSize::new(595.0, 842.0),
            segs,
            boxes,
            Some(&PageText::from_chars(chars)),
            Vec::new(),
        )
    }

    fn rule(y: f32, x1: f32, x2: f32) -> VectorSegment {
        VectorSegment { x1, y1: y, x2, y2: y }
    }

    #[test]
    fn fields_are_ordered_by_row_however_their_heights_overlap() {
        // Two rows a little out of line, given in the wrong order.
        let mut rects: Vec<PageRect> = [(300.0, 101.0), (50.0, 130.0), (50.0, 103.0), (300.0, 128.0)]
            .map(|(x, y)| PageRect::new(x, y, 80.0, 12.0))
            .to_vec();
        sort_into_rows(&mut rects, |r| *r);
        let order: Vec<(f32, f32)> = rects.iter().map(|r| (r.x, r.y)).collect();
        assert_eq!(order, [(50.0, 103.0), (300.0, 101.0), (50.0, 130.0), (300.0, 128.0)]);

        // Dense tables used to crash here.
        let mut seed = 7_u32;
        let mut next = |range: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((seed >> 16) % range) as f32
        };
        for _ in 0..50 {
            let mut dense: Vec<PageRect> = (0..300)
                .map(|_| PageRect::new(next(500), next(200), 20.0, 4.0 + next(40)))
                .collect();
            sort_into_rows(&mut dense, |r| *r);
            assert_eq!(dense.len(), 300);
        }
    }

    #[test]
    fn labels_that_line_up_by_chance_do_not_hide_the_real_blank() {
        // A label column, with "Day Month Year" captions elsewhere on the page.
        let mut chars = Vec::new();
        for (i, label) in ["Number", "Name", "Born", "Signed"].iter().enumerate() {
            let y = 100.0 + i as f32 * 40.0;
            chars.extend(make_text_chars(&format!("2.{i}"), 50.0, y, 8.0));
            chars.extend(make_text_chars(label, 92.0, y, 8.0));
        }
        for y in [180.0, 220.0] {
            for (x, caption) in [(232.0, "Day"), (286.0, "Month"), (339.0, "Year")] {
                chars.extend(make_text_chars(caption, x, y, 8.0));
            }
        }
        chars.extend(make_text_chars(&"x".repeat(115), 50.0, 60.0, 8.0));
        let layout = analyze(&[rule(150.0, 227.0, 520.0)], &[], chars);
        let fillable: Vec<_> = layout.fields.iter().filter(|f| layout.is_fillable(f, true)).collect();
        assert_eq!(fillable.len(), 1, "{fillable:?}");
        assert!(matches!(fillable[0].kind, FormFieldKind::BlankLine { .. }));
        assert_eq!(fillable[0].rect.x, 227.0);
    }

    #[test]
    fn separators_underlines_and_shading_are_not_fields() {
        let mut chars = make_text_chars(&"x".repeat(115), 50.0, 60.0, 8.0);
        chars.extend(make_text_chars("a link here", 100.0, 200.0, 10.0));
        chars.extend(make_text_chars("Shaded heading", 55.0, 302.0, 8.0));
        let fill = |y: f32| VectorBox {
            rect: PageRect::new(50.0, y, 480.0, 12.0),
            is_round: false,
            is_stroked: false,
            is_light_fill: true,
        };
        let segs = [rule(74.0, 50.0, 528.0), rule(211.0, 100.0, 157.0)];
        let boxes = [fill(288.0), fill(300.0), fill(312.0)];
        let layout = analyze(&segs, &boxes, chars);
        assert!(layout.fields.is_empty(), "{:?}", layout.fields);
    }

    #[test]
    fn repeated_page_wide_rules_are_separators_but_a_lone_one_is_not() {
        let line = || make_text_chars(&"x".repeat(115), 50.0, 160.0, 8.0);
        assert_eq!(analyze(&[rule(200.0, 50.0, 528.0)], &[], line()).fields.len(), 1);

        let mut filled = line();
        filled.extend(make_text_chars("My answer", 53.0, 189.0, 10.0));
        let filled = analyze(&[rule(200.0, 50.0, 528.0)], &[], filled);
        assert_eq!(filled.fields[0].kind.current_text(), "My answer");

        let mut chars = line();
        chars.extend(make_text_chars("Next question", 50.0, 230.0, 8.0));
        let segs = [rule(200.0, 50.0, 528.0), rule(270.0, 50.0, 528.0)];
        assert!(analyze(&segs, &[], chars).fields.is_empty());
    }

    #[test]
    fn evenly_ruled_page_wide_lines_are_writing_lines() {
        let chars = make_text_chars(&"x".repeat(115), 50.0, 60.0, 8.0);
        let segs = [rule(120.0, 50.0, 528.0), rule(144.0, 50.0, 528.0), rule(168.0, 50.0, 528.0)];
        assert_eq!(analyze(&segs, &[], chars).fields.len(), 3);
    }

    #[test]
    fn wingdings_boxes_are_checkboxes_only_when_standalone() {
        let mut chars = make_text_chars("\u{F06F} Yes", 100.0, 100.0, 10.0);
        chars.extend(make_text_chars("ab\u{F06F}cd", 100.0, 200.0, 10.0));
        let layout = analyze(&[], &[], chars);
        assert_eq!(layout.fields.len(), 1, "{:?}", layout.fields);
        assert!(layout.fields[0].kind.is_checkbox_like());
    }

    #[test]
    fn overlapping_short_ticks_do_not_make_a_tall_cell() {
        // Each tick is reported three times, as thin filled bars are.
        let mut segs = vec![rule(100.0, 200.0, 440.0), rule(190.0, 200.0, 440.0)];
        for i in 0..=8 {
            let x = 200.0 + i as f32 * 26.0;
            for dx in [0.0, 0.2, 0.4] {
                segs.push(VectorSegment { x1: x + dx, y1: 165.0, x2: x + dx, y2: 190.0 });
            }
        }
        let layout = analyze(&segs, &[], Vec::new());
        assert!(!layout.fields.iter().any(|f| matches!(f.kind, FormFieldKind::TableCell { .. })));
    }

    #[test]
    fn annotations_from_other_apps_fill_the_fields_they_cover() {
        let boxes = vec![
            VectorBox::square(PageRect::new(50.0, 200.0, 11.0, 11.0)),
            VectorBox::square(PageRect::new(50.0, 213.0, 11.0, 11.0)),
        ];
        let mut layout = analyze(&[rule(150.0, 227.0, 420.0)], &boxes, Vec::new());
        let note = |x: f32, y: f32, text: &str| TypedNote {
            rect: PageRect::new(x, y, 60.0, 16.0),
            text: text.to_string(),
        };
        layout.attach_annotations(
            vec![note(232.0, 132.0, "INDIA"), note(300.0, 500.0, "loose")],
            &[PageRect::new(46.0, 205.0, 34.0, 18.0)],
        );
        let line = layout.fields.iter().find(|f| f.kind.is_text_editable()).unwrap();
        assert_eq!(line.kind.current_text(), "INDIA");
        assert!(line.rect.y <= 132.0, "the editor must cover the old text");
        let ticked: Vec<bool> = layout
            .fields
            .iter()
            .filter(|f| f.kind.is_checkbox_like())
            .map(|f| f.kind.is_checked())
            .collect();
        assert_eq!(ticked, [false, true], "only the box the tick mostly covers");
        let entry = layout.entry_at(PagePoint::new(310.0, 505.0), None, PageSize::new(595.0, 842.0));
        assert_eq!(entry.kind.current_text(), "loose");
    }

    #[test]
    fn clicking_outside_fields_edits_text_or_adds_an_entry() {
        let mut chars = make_text_chars("Place and date", 100.0, 100.0, 10.0);
        chars.extend(make_text_chars("Right", 300.0, 100.0, 10.0));
        let pt = PageText::from_chars(chars);
        let layout = PageFormLayout::empty(PageIndex::new(0));
        let size = PageSize::new(595.0, 842.0);

        let edit = layout.entry_at(PagePoint::new(120.0, 105.0), Some(&pt), size);
        assert_eq!(edit.kind.current_text(), "Place and date");
        assert!((edit.rect.x - 97.0).abs() < 0.01);
        assert!(edit.rect.right() <= 300.0);

        let blank = layout.entry_at(PagePoint::new(100.0, 300.0), Some(&pt), size);
        assert_eq!(blank.kind.current_text(), "");
        assert!(blank.rect.width > 300.0);
    }

    #[test]
    fn detects_borderless_multi_column_table() {
        let mut chars = Vec::new();
        chars.extend(make_text_chars("Item", 40.0, 100.0, 11.0));
        chars.extend(make_text_chars("Qty", 220.0, 100.0, 11.0));
        chars.extend(make_text_chars("Price", 380.0, 100.0, 11.0));
        chars.extend(make_text_chars("Apples", 40.0, 122.0, 11.0));
        chars.extend(make_text_chars("3", 220.0, 122.0, 11.0));
        chars.extend(make_text_chars("$4.50", 380.0, 122.0, 11.0));
        let pt = PageText::from_chars(chars);

        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &[],
            &[],
            Some(&pt),
            Vec::new(),
        );
        let cells: Vec<&FormField> = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::TableCell { .. }))
            .collect();
        assert_eq!(cells.len(), 6, "expected 3x2 borderless cells, got {cells:?}");
        assert_eq!(cells[0].kind.current_text(), "Item");
        assert_eq!(cells[1].kind.current_text(), "Qty");
        assert_eq!(cells[2].kind.current_text(), "Price");
        assert_eq!(cells[3].kind.current_text(), "Apples");
        assert_eq!(cells[4].kind.current_text(), "3");
        assert_eq!(cells[5].kind.current_text(), "$4.50");
    }

    #[test]
    fn detects_four_segment_square_checkbox_and_marked_state() {
        let segs = vec![
            VectorSegment { x1: 20.0, y1: 40.0, x2: 32.0, y2: 40.0 },
            VectorSegment { x1: 20.0, y1: 52.0, x2: 32.0, y2: 52.0 },
            VectorSegment { x1: 20.0, y1: 40.0, x2: 20.0, y2: 52.0 },
            VectorSegment { x1: 32.0, y1: 40.0, x2: 32.0, y2: 52.0 },
            // Diagonal tick inside box
            VectorSegment { x1: 22.0, y1: 46.0, x2: 25.0, y2: 49.0 },
            VectorSegment { x1: 25.0, y1: 49.0, x2: 30.0, y2: 42.0 },
        ];
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &segs,
            &[],
            None,
            Vec::new(),
        );
        let cb = layout
            .fields
            .iter()
            .find(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
            .expect("4-segment checkbox detected");
        assert!(cb.kind.is_checked(), "expected diagonal tick to mark checkbox checked");
    }

    #[test]
    fn detects_radio_circle_and_filled_dot_state() {
        let boxes = vec![
            VectorBox {
                rect: PageRect::new(40.0, 80.0, 12.0, 12.0),
                is_round: true,
                is_stroked: true,
                is_light_fill: false,
            },
            VectorBox {
                rect: PageRect::new(43.0, 83.0, 6.0, 6.0),
                is_round: true,
                is_stroked: false,
                is_light_fill: false,
            },
        ];
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &[],
            &boxes,
            None,
            Vec::new(),
        );
        let radio = layout
            .fields
            .iter()
            .find(|f| f.kind.is_radio())
            .expect("radio button detected");
        assert!(radio.kind.is_checked(), "expected inner filled dot to mark radio checked");
    }

    #[test]
    fn detects_unicode_ascii_controls_and_underscore_blank_lines() {
        let mut chars = Vec::new();
        chars.extend(make_text_chars("☐ Agree  ○ Option  [x] Done  ( ) No", 30.0, 60.0, 11.0));
        chars.extend(make_text_chars("Name: __________", 30.0, 100.0, 11.0));
        let pt = PageText::from_chars(chars);

        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &[],
            &[],
            Some(&pt),
            Vec::new(),
        );
        let cbs: Vec<&FormField> = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::CheckBox { .. }))
            .collect();
        let radios: Vec<&FormField> = layout.fields.iter().filter(|f| f.kind.is_radio()).collect();
        let blanks: Vec<&FormField> = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::BlankLine { .. }))
            .collect();

        assert_eq!(cbs.len(), 2, "expected 2 checkboxes, got {cbs:?}");
        assert!(!cbs[0].kind.is_checked());
        assert!(cbs[1].kind.is_checked());
        assert_eq!(radios.len(), 2, "expected 2 radios, got {radios:?}");
        assert!(!blanks.is_empty(), "expected underscore blank line");
    }

    #[test]
    fn detects_small_square_ruled_cell_as_checkbox() {
        let xs = [40.0, 58.0, 200.0];
        let ys = [100.0, 118.0];
        let mut segs = Vec::new();
        for &y in &ys {
            segs.push(VectorSegment { x1: xs[0], y1: y, x2: xs[2], y2: y });
        }
        for &x in &xs {
            segs.push(VectorSegment { x1: x, y1: ys[0], x2: x, y2: ys[1] });
        }
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &segs,
            &[],
            None,
            Vec::new(),
        );
        assert!(
            layout.fields.iter().any(|f| matches!(f.kind, FormFieldKind::CheckBox { .. })),
            "expected small 18x18 table cell to classify as checkbox"
        );
    }

    #[test]
    fn detects_open_top_comb_fields_and_ignores_thick_dividers() {
        // 2.1 V-number: 10-slot open-top comb (baseline y=100, ticks y=88..100, width 16pt)
        let mut segs = vec![VectorSegment { x1: 180.0, y1: 100.0, x2: 340.0, y2: 100.0 }];
        for i in 0..=10 {
            let x = 180.0 + i as f32 * 16.0;
            segs.push(VectorSegment { x1: x, y1: 88.0, x2: x, y2: 100.0 });
        }
        // 2.3 Date of birth: 8-slot open-top comb (baseline y=160, ticks y=148..160)
        segs.push(VectorSegment { x1: 180.0, y1: 160.0, x2: 340.0, y2: 160.0 });
        for i in 0..=8 {
            let x = 180.0 + i as f32 * 20.0;
            segs.push(VectorSegment { x1: x, y1: 148.0, x2: x, y2: 160.0 });
        }
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &segs,
            &[],
            None,
            Vec::new(),
        );
        let combs: Vec<&Vec<PageRect>> = layout
            .fields
            .iter()
            .filter_map(|f| match &f.kind {
                FormFieldKind::CombField { cell_rects, .. } => Some(cell_rects),
                _ => None,
            })
            .collect();
        assert_eq!(combs.len(), 2, "expected 2 comb fields, got {:?}", layout.fields);
        assert_eq!(combs[0].len(), 10);
        assert_eq!(combs[1].len(), 8);
    }

    #[test]
    fn detects_adjacent_closed_boxes_as_comb_not_checkboxes() {
        let boxes: Vec<VectorBox> = (0..6)
            .map(|i| VectorBox::square(PageRect::new(100.0 + i as f32 * 16.0, 120.0, 16.0, 18.0)))
            .collect();
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &[],
            &boxes,
            None,
            Vec::new(),
        );
        let cbs = layout
            .fields
            .iter()
            .filter(|f| f.kind.is_checkbox_like())
            .count();
        let combs = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::CombField { .. }))
            .count();
        assert_eq!(cbs, 0, "closed comb boxes should not be checkboxes");
        assert_eq!(combs, 1, "expected 1 comb field");
    }

    #[test]
    fn detects_open_top_wide_columns() {
        // | First | Last | City | with no top horizontal line.
        let segs = vec![
            VectorSegment { x1: 50.0, y1: 120.0, x2: 350.0, y2: 120.0 },
            VectorSegment { x1: 50.0, y1: 100.0, x2: 50.0, y2: 120.0 },
            VectorSegment { x1: 150.0, y1: 100.0, x2: 150.0, y2: 120.0 },
            VectorSegment { x1: 250.0, y1: 100.0, x2: 250.0, y2: 120.0 },
            VectorSegment { x1: 350.0, y1: 100.0, x2: 350.0, y2: 120.0 },
        ];
        let layout = analyze_page_form(
            PageIndex::new(0),
            PageSize::new(612.0, 792.0),
            &segs,
            &[],
            None,
            Vec::new(),
        );
        let cells = layout
            .fields
            .iter()
            .filter(|f| matches!(f.kind, FormFieldKind::TableCell { .. }))
            .count();
        assert_eq!(cells, 3, "expected 3 open-top columns, got {:?}", layout.fields);
    }
}
