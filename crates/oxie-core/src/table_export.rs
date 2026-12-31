//! Tables found on a page, and the formats they can be copied in.

use crate::geometry::PageRect;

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
}
