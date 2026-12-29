//! Pure-Rust extraction and formatting of detected tables from `PageFormLayout`.

use std::collections::HashSet;

use crate::document::PageText;
use crate::form::{FormField, FormFieldKind, PageFormLayout};
use crate::geometry::{PagePoint, PageRect};

/// Maximum horizontal and vertical gap (in PDF points) between adjacent cells
/// belonging to the same table.
const TABLE_CONNECT_GAP_PT: f32 = 18.0;

/// Padding (in PDF points) applied when hit-testing a table bounding box.
const TABLE_HIT_PADDING_PT: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableFormat {
    Csv,
    Tsv,
    Markdown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedTable {
    pub bounds: PageRect,
    pub rows: Vec<Vec<String>>,
}

struct CellEntry<'a> {
    field: &'a FormField,
    row: usize,
    col: usize,
    existing_text: &'a str,
}

/// Extract all connected tables formed by `FormFieldKind::TableCell` entries,
/// sorted top-to-bottom (`bounds.y`, then `bounds.x`).
pub fn extract_tables_from_layout(
    layout: &PageFormLayout,
    page_text: Option<&PageText>,
) -> Vec<ExtractedTable> {
    let cells: Vec<CellEntry<'_>> = layout
        .fields
        .iter()
        .filter_map(|field| match &field.kind {
            FormFieldKind::TableCell {
                row,
                col,
                existing_text,
                ..
            } => Some(CellEntry {
                field,
                row: *row,
                col: *col,
                existing_text: existing_text.as_str(),
            }),
            _ => None,
        })
        .collect();

    if cells.is_empty() {
        return Vec::new();
    }

    let groups = group_connected_cells(&cells);
    let mut tables = Vec::with_capacity(groups.len());

    for group in groups {
        if let Some(table) = build_table(&cells, &group, page_text) {
            tables.push(table);
        }
    }

    tables.sort_by(|a, b| {
        a.bounds
            .y
            .total_cmp(&b.bounds.y)
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
    });

    tables
}

/// Return the extracted table whose bounds contain `pt` (expanded by 4 pt padding).
pub fn extract_table_at_point(
    layout: &PageFormLayout,
    page_text: Option<&PageText>,
    pt: PagePoint,
) -> Option<ExtractedTable> {
    extract_tables_from_layout(layout, page_text)
        .into_iter()
        .filter(|table| {
            let b = table.bounds;
            let padded = PageRect::new(
                b.x - TABLE_HIT_PADDING_PT,
                b.y - TABLE_HIT_PADDING_PT,
                b.width + TABLE_HIT_PADDING_PT * 2.0,
                b.height + TABLE_HIT_PADDING_PT * 2.0,
            );
            padded.contains(pt)
        })
        .min_by(|a, b| {
            (a.bounds.width * a.bounds.height).total_cmp(&(b.bounds.width * b.bounds.height))
        })
}

/// Format an extracted table as RFC-4180 CSV, TSV, or GitHub-Flavored Markdown.
pub fn format_table(table: &ExtractedTable, format: TableFormat) -> String {
    if table.rows.is_empty() {
        return String::new();
    }

    match format {
        TableFormat::Csv => table
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| escape_csv_cell(cell))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        TableFormat::Tsv => table
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| sanitize_tsv_cell(cell))
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        TableFormat::Markdown => format_markdown_table(&table.rows),
    }
}

fn group_connected_cells(cells: &[CellEntry<'_>]) -> Vec<Vec<usize>> {
    let n = cells.len();
    let mut parent: Vec<usize> = (0..n).collect();

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    for (i, cell_i) in cells.iter().enumerate() {
        let ra = cell_i.field.rect;
        for (j, cell_j) in cells.iter().enumerate().skip(i + 1) {
            let rb = cell_j.field.rect;
            if rects_within_gap(ra, rb, TABLE_CONNECT_GAP_PT) {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }

    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        if let Some((_, members)) = groups.iter_mut().find(|(r, _)| *r == root) {
            members.push(i);
        } else {
            groups.push((root, vec![i]));
        }
    }

    groups.into_iter().map(|(_, members)| members).collect()
}

fn rects_within_gap(a: PageRect, b: PageRect, gap: f32) -> bool {
    a.x - gap <= b.right()
        && b.x - gap <= a.right()
        && a.y - gap <= b.bottom()
        && b.y - gap <= a.bottom()
}

fn build_table(
    cells: &[CellEntry<'_>],
    group: &[usize],
    page_text: Option<&PageText>,
) -> Option<ExtractedTable> {
    if group.is_empty() {
        return None;
    }

    let mut bounds = cells[group[0]].field.rect;
    for &idx in &group[1..] {
        bounds = bounds.union(cells[idx].field.rect);
    }

    let has_distinct_coords = {
        let mut seen = HashSet::with_capacity(group.len());
        group.iter().all(|&idx| seen.insert((cells[idx].row, cells[idx].col)))
    };

    let (coords, n_rows, n_cols): (Vec<(usize, usize)>, usize, usize) = if has_distinct_coords {
        let mut row_vals: Vec<usize> = group.iter().map(|&idx| cells[idx].row).collect();
        row_vals.sort_unstable();
        row_vals.dedup();
        let mut col_vals: Vec<usize> = group.iter().map(|&idx| cells[idx].col).collect();
        col_vals.sort_unstable();
        col_vals.dedup();

        let mapped = group
            .iter()
            .map(|&idx| {
                let r = row_vals.binary_search(&cells[idx].row).unwrap_or(0);
                let c = col_vals.binary_search(&cells[idx].col).unwrap_or(0);
                (r, c)
            })
            .collect();
        (mapped, row_vals.len(), col_vals.len())
    } else {
        cluster_cells_by_geometry(cells, group)
    };

    let mut rows = vec![vec![String::new(); n_cols]; n_rows];
    for (&cell_idx, &(r, c)) in group.iter().zip(coords.iter()) {
        let cell = &cells[cell_idx];
        let trimmed = cell.existing_text.trim();
        let text = if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            extract_cell_text(page_text, cell.field.rect)
        };
        if !text.is_empty() {
            if rows[r][c].is_empty() {
                rows[r][c] = text;
            } else {
                rows[r][c].push(' ');
                rows[r][c].push_str(&text);
            }
        }
    }

    Some(ExtractedTable { bounds, rows })
}

fn cluster_cells_by_geometry(
    cells: &[CellEntry<'_>],
    group: &[usize],
) -> (Vec<(usize, usize)>, usize, usize) {
    let min_h = group
        .iter()
        .map(|&idx| cells[idx].field.rect.height)
        .fold(f32::INFINITY, f32::min)
        .max(1.0);
    let min_w = group
        .iter()
        .map(|&idx| cells[idx].field.rect.width)
        .fold(f32::INFINITY, f32::min)
        .max(1.0);

    let y_tol = (min_h * 0.5).max(4.0);
    let x_tol = (min_w * 0.5).max(6.0);

    let row_centers = cluster_centers(
        group
            .iter()
            .map(|&idx| cells[idx].field.rect.y + cells[idx].field.rect.height * 0.5),
        y_tol,
    );
    let col_centers = cluster_centers(
        group
            .iter()
            .map(|&idx| cells[idx].field.rect.x + cells[idx].field.rect.width * 0.5),
        x_tol,
    );

    let coords = group
        .iter()
        .map(|&idx| {
            let rect = cells[idx].field.rect;
            let cy = rect.y + rect.height * 0.5;
            let cx = rect.x + rect.width * 0.5;
            let r = nearest_center(&row_centers, cy);
            let c = nearest_center(&col_centers, cx);
            (r, c)
        })
        .collect();

    (coords, row_centers.len().max(1), col_centers.len().max(1))
}

fn cluster_centers(values: impl Iterator<Item = f32>, tol: f32) -> Vec<f32> {
    let mut sorted: Vec<f32> = values.collect();
    sorted.sort_by(f32::total_cmp);

    let mut clusters: Vec<(f32, usize)> = Vec::new();
    for v in sorted {
        if let Some((sum, count)) = clusters.last_mut()
            && (v - (*sum / *count as f32)).abs() <= tol
        {
            *sum += v;
            *count += 1;
            continue;
        }
        clusters.push((v, 1));
    }

    clusters
        .into_iter()
        .map(|(sum, count)| sum / count as f32)
        .collect()
}

fn nearest_center(centers: &[f32], value: f32) -> usize {
    centers
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (**a - value).abs().total_cmp(&(**b - value).abs()))
        .map_or(0, |(idx, _)| idx)
}

fn extract_cell_text(page_text: Option<&PageText>, rect: PageRect) -> String {
    let Some(pt) = page_text else {
        return String::new();
    };
    let raw: String = pt
        .chars
        .iter()
        .filter(|tc| {
            let cx = tc.rect.x + tc.rect.width * 0.5;
            let cy = tc.rect.y + tc.rect.height * 0.5;
            rect.contains(PagePoint::new(cx, cy))
        })
        .map(|tc| tc.ch)
        .collect();
    collapse_whitespace(&raw)
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escape_csv_cell(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        let mut out = String::with_capacity(cell.len() + 2);
        out.push('"');
        for ch in cell.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        cell.to_string()
    }
}

fn sanitize_tsv_cell(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut prev_cr = false;
    for ch in cell.chars() {
        if prev_cr && ch == '\n' {
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        match ch {
            '\t' | '\n' => out.push(' '),
            '\r' => {
                out.push(' ');
                prev_cr = true;
            }
            other => out.push(other),
        }
    }
    out
}

fn sanitize_markdown_cell(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut prev_cr = false;
    for ch in cell.chars() {
        if prev_cr && ch == '\n' {
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        match ch {
            '|' => out.push_str(r"\|"),
            '\n' => out.push(' '),
            '\r' => {
                out.push(' ');
                prev_cr = true;
            }
            other => out.push(other),
        }
    }
    out
}

fn format_markdown_table(rows: &[Vec<String>]) -> String {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return String::new();
    }

    let format_row = |row: &[String]| -> String {
        let mut line = String::from("|");
        for c in 0..col_count {
            line.push(' ');
            if let Some(cell) = row.get(c) {
                line.push_str(&sanitize_markdown_cell(cell));
            }
            line.push_str(" |");
        }
        line
    };

    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(format_row(&rows[0]));

    let mut sep = String::from("|");
    for _ in 0..col_count {
        sep.push_str(" --- |");
    }
    lines.push(sep);

    for row in &rows[1..] {
        lines.push(format_row(row));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{PageIndex, TextChar};
    use crate::form::FormFieldSource;

    fn cell(id: u32, row: usize, col: usize, col_count: usize, rect: PageRect, text: &str) -> FormField {
        FormField {
            id,
            page: PageIndex::new(0),
            rect,
            source: FormFieldSource::DetectedFlat,
            kind: FormFieldKind::TableCell {
                row,
                col,
                col_count,
                existing_text: text.to_string(),
            },
            name: format!("Cell {row},{col}"),
            font_size_pt: 10.0,
            read_only: false,
        }
    }

    fn text_in_rect(text: &str, x: f32, y: f32) -> Vec<TextChar> {
        text.chars()
            .enumerate()
            .map(|(i, ch)| TextChar::simple(ch, PageRect::new(x + i as f32 * 5.0, y, 5.0, 10.0)))
            .collect()
    }

    #[test]
    fn extracts_two_separate_tables_sorted_top_to_bottom() {
        let mut layout = PageFormLayout::empty(PageIndex::new(0));
        // Push bottom table first to verify sorting.
        layout.fields.push(cell(1, 5, 0, 2, PageRect::new(20.0, 200.0, 80.0, 20.0), "Total"));
        layout.fields.push(cell(2, 5, 1, 2, PageRect::new(100.0, 200.0, 80.0, 20.0), "42"));
        // Top table separated vertically by > 18 pt.
        layout.fields.push(cell(3, 0, 0, 2, PageRect::new(20.0, 20.0, 80.0, 20.0), "Name"));
        layout.fields.push(cell(4, 0, 1, 2, PageRect::new(100.0, 20.0, 80.0, 20.0), "Role"));
        layout.fields.push(cell(5, 1, 0, 2, PageRect::new(20.0, 40.0, 80.0, 20.0), "Alice"));
        layout.fields.push(cell(6, 1, 1, 2, PageRect::new(100.0, 40.0, 80.0, 20.0), "Admin"));
        // Non-table field should be ignored.
        layout.fields.push(FormField {
            id: 99,
            page: PageIndex::new(0),
            rect: PageRect::new(20.0, 30.0, 12.0, 12.0),
            source: FormFieldSource::DetectedFlat,
            kind: FormFieldKind::CheckBox { checked: false },
            name: "CB".into(),
            font_size_pt: 10.0,
            read_only: false,
        });

        let tables = extract_tables_from_layout(&layout, None);
        assert_eq!(tables.len(), 2);

        assert_eq!(tables[0].bounds, PageRect::new(20.0, 20.0, 160.0, 40.0));
        assert_eq!(
            tables[0].rows,
            vec![
                vec!["Name".to_string(), "Role".to_string()],
                vec!["Alice".to_string(), "Admin".to_string()],
            ]
        );

        assert_eq!(tables[1].bounds, PageRect::new(20.0, 200.0, 160.0, 20.0));
        assert_eq!(tables[1].rows, vec![vec!["Total".to_string(), "42".to_string()]]);
    }

    #[test]
    fn resolves_empty_cells_from_page_text() {
        let mut layout = PageFormLayout::empty(PageIndex::new(0));
        layout.fields.push(cell(1, 0, 0, 2, PageRect::new(10.0, 10.0, 100.0, 20.0), "  Item  "));
        layout.fields.push(cell(2, 0, 1, 2, PageRect::new(110.0, 10.0, 100.0, 20.0), "   "));

        let mut chars = text_in_rect("  Qty   (pcs)\n", 115.0, 14.0);
        // Outside cell rect — must not leak in.
        chars.extend(text_in_rect("Outside", 300.0, 14.0));
        let page_text = PageText::from_chars(chars);

        let tables = extract_tables_from_layout(&layout, Some(&page_text));
        assert_eq!(tables.len(), 1);
        assert_eq!(
            tables[0].rows,
            vec![vec!["Item".to_string(), "Qty (pcs)".to_string()]]
        );
    }

    #[test]
    fn hit_tests_table_at_point_with_padding() {
        let mut layout = PageFormLayout::empty(PageIndex::new(0));
        layout.fields.push(cell(1, 0, 0, 1, PageRect::new(50.0, 50.0, 100.0, 30.0), "A"));
        layout.fields.push(cell(2, 0, 0, 1, PageRect::new(50.0, 150.0, 100.0, 30.0), "B"));

        // Inside with 4 pt padding.
        let hit_top = extract_table_at_point(&layout, None, PagePoint::new(47.0, 50.0));
        assert_eq!(hit_top.unwrap().rows[0][0], "A");

        let hit_bottom = extract_table_at_point(&layout, None, PagePoint::new(100.0, 183.0));
        assert_eq!(hit_bottom.unwrap().rows[0][0], "B");

        // Outside padding (> 4 pt away).
        assert!(extract_table_at_point(&layout, None, PagePoint::new(45.0, 50.0)).is_none());
        assert!(extract_table_at_point(&layout, None, PagePoint::new(100.0, 115.0)).is_none());
    }

    #[test]
    fn formats_csv_rfc4180_tsv_and_markdown() {
        let table = ExtractedTable {
            bounds: PageRect::new(0.0, 0.0, 100.0, 40.0),
            rows: vec![
                vec!["Name".into(), "Notes".into(), "Pipe".into()],
                vec!["Doe, \"Jane\"".into(), "line1\nline2\t!".into(), "a|b".into()],
            ],
        };

        let csv = format_table(&table, TableFormat::Csv);
        assert_eq!(
            csv,
            "Name,Notes,Pipe\n\"Doe, \"\"Jane\"\"\",\"line1\nline2\t!\",a|b"
        );

        let tsv = format_table(&table, TableFormat::Tsv);
        assert_eq!(
            tsv,
            "Name\tNotes\tPipe\nDoe, \"Jane\"\tline1 line2 !\ta|b"
        );

        let md = format_table(&table, TableFormat::Markdown);
        assert_eq!(
            md,
            "| Name | Notes | Pipe |\n| --- | --- | --- |\n| Doe, \"Jane\" | line1 line2\t! | a\\|b |"
        );
    }

    #[test]
    fn falls_back_to_geometry_clustering_for_duplicate_coords() {
        let mut layout = PageFormLayout::empty(PageIndex::new(0));
        layout.fields.push(cell(1, 0, 0, 2, PageRect::new(10.0, 10.0, 50.0, 20.0), "R0C0"));
        layout.fields.push(cell(2, 0, 0, 2, PageRect::new(60.0, 10.0, 50.0, 20.0), "R0C1"));
        layout.fields.push(cell(3, 0, 0, 2, PageRect::new(10.0, 30.0, 50.0, 20.0), "R1C0"));
        layout.fields.push(cell(4, 0, 0, 2, PageRect::new(60.0, 30.0, 50.0, 20.0), "R1C1"));

        let tables = extract_tables_from_layout(&layout, None);
        assert_eq!(tables.len(), 1);
        assert_eq!(
            tables[0].rows,
            vec![
                vec!["R0C0".to_string(), "R0C1".to_string()],
                vec!["R1C0".to_string(), "R1C1".to_string()],
            ]
        );
    }
}
