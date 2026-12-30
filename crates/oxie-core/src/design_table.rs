//! Tables in designs: rows of text in columns.

use serde_json::{Value, json};

use crate::design::{TextAlign, Tone};

pub const MOST_ROWS: usize = 200;
pub const MOST_COLUMNS: usize = 20;
/// A column is never narrower than this part of the table.
const NARROWEST: f64 = 0.03;

/// A row and a column.
pub type Spot = (usize, usize);

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// All of them are as long as there are columns.
    pub rows: Vec<Vec<String>>,
    /// Parts of the whole width, which add up to 1.
    widths: Vec<f64>,
    pub aligns: Vec<TextAlign>,
    pub size: f64,
    /// The color of the first row, if that is a header.
    pub tone: Tone,
    pub header: bool,
    pub stripes: bool,
}

impl Table {
    /// As many rows and columns as there are in `rows`. Columns of numbers are on the right.
    pub fn new(mut rows: Vec<Vec<String>>) -> Self {
        rows.truncate(MOST_ROWS);
        if rows.is_empty() {
            rows.push(Vec::new());
        }
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0).clamp(1, MOST_COLUMNS);
        rows.iter_mut().for_each(|r| r.resize(columns, String::new()));
        Self {
            aligns: (0..columns).map(|c| usual_align(&rows, c)).collect(),
            widths: vec![1.0 / columns as f64; columns],
            rows,
            size: 11.0,
            tone: Tone::Dark,
            header: true,
            stripes: false,
        }
    }

    pub fn empty(rows: usize, columns: usize) -> Self {
        Self::new(vec![vec![String::new(); columns]; rows])
    }

    pub fn columns(&self) -> usize {
        self.widths.len()
    }

    /// Where the columns begin, and where the last one ends, from 0 to 1.
    pub fn borders(&self) -> Vec<f64> {
        let mut at = 0.0;
        let mut borders = vec![0.0];
        borders.extend(self.widths.iter().map(|w| {
            at += w;
            at
        }));
        borders
    }

    /// The nearest place that there is.
    pub fn within(&self, (row, column): Spot) -> Spot {
        (row.min(self.rows.len() - 1), column.min(self.columns() - 1))
    }

    pub fn add_row(&mut self, after: usize) {
        if self.rows.len() < MOST_ROWS {
            self.rows.insert((after + 1).min(self.rows.len()), vec![String::new(); self.columns()]);
        }
    }

    pub fn remove_row(&mut self, row: usize) {
        if self.rows.len() > 1 && row < self.rows.len() {
            self.rows.remove(row);
        }
    }

    pub fn add_column(&mut self, after: usize) {
        let count = self.columns();
        if count < MOST_COLUMNS {
            let at = (after + 1).min(count);
            self.rows.iter_mut().for_each(|r| r.insert(at, String::new()));
            self.aligns.insert(at, TextAlign::Left);
            self.widths.insert(at, 1.0 / count as f64);
            self.even_out();
        }
    }

    pub fn remove_column(&mut self, column: usize) {
        if self.columns() > 1 && column < self.columns() {
            self.rows.iter_mut().for_each(|r| drop(r.remove(column)));
            self.aligns.remove(column);
            self.widths.remove(column);
            self.even_out();
        }
    }

    /// Make the widths add up to 1 again, none of them too narrow.
    fn even_out(&mut self) {
        let sum: f64 = self.widths.iter().sum();
        self.widths.iter_mut().for_each(|w| *w = (*w / sum).max(NARROWEST));
        let sum: f64 = self.widths.iter().sum();
        self.widths.iter_mut().for_each(|w| *w /= sum);
    }

    /// Move the line after `column`, which makes the next one narrower or wider.
    pub fn move_border(&mut self, column: usize, by: f64) {
        if column + 1 < self.columns() {
            let (a, b) = (self.widths[column], self.widths[column + 1]);
            let least = NARROWEST.min(a).min(b);
            let by = by.clamp(least - a, b - least);
            self.widths[column] += by;
            self.widths[column + 1] -= by;
        }
    }

    /// Put cells in from a place on, with more rows and columns if they are needed.
    pub fn fill(&mut self, (row, column): Spot, cells: &[Vec<String>]) {
        let wide = cells.iter().map(Vec::len).max().unwrap_or(0);
        while self.columns() < (column + wide).min(MOST_COLUMNS) {
            self.add_column(self.columns());
        }
        while self.rows.len() < (row + cells.len()).min(MOST_ROWS) {
            self.add_row(self.rows.len());
        }
        let fresh: Vec<_> = (column..self.columns().min(column + wide))
            .filter(|c| self.rows.iter().skip(1).all(|r| r[*c].is_empty()))
            .collect();
        for (to, from) in self.rows.iter_mut().skip(row).zip(cells) {
            to.iter_mut().skip(column).zip(from).for_each(|(to, from)| to.clone_from(from));
        }
        for c in fresh {
            if usual_align(&self.rows, c) == TextAlign::Right {
                self.aligns[c] = TextAlign::Right;
            }
        }
    }

    /// The words, as spreadsheets take them.
    pub fn text(&self) -> String {
        let cell = |c: &String| {
            if c.contains(['\n', '\t', '"']) { format!("\"{}\"", c.replace('"', "\"\"")) } else { c.clone() }
        };
        let rows: Vec<_> = self.rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join("\t")).collect();
        rows.join("\n")
    }

    pub(crate) fn value(&self) -> Value {
        let short = |n: &f64| (n * 100_000.0).round() / 100_000.0;
        json!({
            "table": self.rows, "widths": self.widths.iter().map(short).collect::<Vec<_>>(),
            "aligns": self.aligns.iter().map(|a| *a as u8).collect::<Vec<_>>(), "size": self.size,
            "tone": self.tone as u8, "header": self.header, "stripes": self.stripes,
        })
    }

    /// What `value` made. Whatever makes no sense is as in a new table.
    pub(crate) fn of(v: &Value) -> Option<Self> {
        let row = |r: &Value| r.as_array().map(|r| r.iter().map(|c| c.as_str().unwrap_or_default().into()).collect());
        let mut table = Self::new(v["table"].as_array()?.iter().filter_map(row).collect());
        let index = |v: &Value| v.as_u64().and_then(|i| usize::try_from(i).ok());
        for (i, (width, align)) in table.widths.iter_mut().zip(&mut table.aligns).enumerate() {
            *width = v["widths"][i].as_f64().filter(|w| (0.001..=1.0).contains(w)).unwrap_or(*width);
            *align = index(&v["aligns"][i]).and_then(|a| TextAlign::ALL.get(a)).copied().unwrap_or(TextAlign::Left);
        }
        // Rounding aside, they are as they were.
        if (table.widths.iter().sum::<f64>() - 1.0).abs() > 0.001 {
            table.even_out();
        }
        table.size = v["size"].as_f64().unwrap_or(11.0).clamp(4.0, 200.0);
        table.tone = index(&v["tone"]).and_then(|t| Tone::ALL.get(t)).copied().unwrap_or(Tone::Dark);
        table.header = v["header"].as_bool().unwrap_or(true);
        table.stripes = v["stripes"].as_bool().unwrap_or(false);
        Some(table)
    }
}

/// Numbers below the first row are on the right.
fn usual_align(rows: &[Vec<String>], column: usize) -> TextAlign {
    let mut filled = rows.iter().skip(1).map(|r| r[column].trim()).filter(|t| !t.is_empty()).peekable();
    let numbers = filled.peek().is_some() && filled.all(is_number);
    if numbers { TextAlign::Right } else { TextAlign::Left }
}

/// Also with a currency, a percent sign or separators.
fn is_number(text: &str) -> bool {
    let signs = "+-−.,'()%€$£₹¥ \u{a0}\u{202f}";
    text.contains(|c: char| c.is_ascii_digit()) && text.chars().all(|c| c.is_ascii_digit() || signs.contains(c))
}

/// Cells copied in a spreadsheet: tabs between columns, and quotes around cells with line breaks.
/// Nothing if this is only text.
pub fn cells_of(text: &str) -> Option<Vec<Vec<String>>> {
    if !text.contains('\t') {
        return None;
    }
    let mut rows = vec![vec![String::new()]];
    let mut quoted = false;
    let mut chars = text.trim_end_matches(['\n', '\r']).chars().peekable();
    let mut start = true;
    while let Some(c) = chars.next() {
        let cell = rows.last_mut()?.last_mut()?;
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if start => quoted = true,
            '\t' if !quoted => {
                rows.last_mut()?.push(String::new());
                start = true;
                continue;
            }
            '\r' => {
                // Alone or before a line feed, it ends a line.
                if chars.peek() == Some(&'\n') {
                    continue;
                }
                if quoted { cell.push('\n') } else { rows.push(vec![String::new()]) }
                start = !quoted;
                continue;
            }
            '\n' if !quoted => {
                rows.push(vec![String::new()]);
                start = true;
                continue;
            }
            c => cell.push(c),
        }
        start = false;
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<String>> {
        text.split('|').map(|r| r.split(',').map(String::from).collect()).collect()
    }

    #[test]
    fn rows_and_columns_come_and_go() {
        let mut t = Table::new(rows("a,b|c"));
        assert_eq!((t.rows.clone(), t.columns()), (rows("a,b|c,"), 2));
        t.add_row(0);
        t.add_column(0);
        assert_eq!(t.rows, rows("a,,b|,,|c,,"));
        assert!((t.borders()[3] - 1.0).abs() < 1e-9 && (t.borders()[1] - 1.0 / 3.0).abs() < 1e-9);
        t.remove_column(1);
        t.remove_row(1);
        assert_eq!(t.rows, rows("a,b|c,"));
        t.move_border(0, 9.0);
        assert!((t.borders()[1] - 0.97).abs() < 1e-9);
        t.move_border(1, 0.2);
        for _ in 0..3 {
            t.remove_row(0);
            t.remove_column(0);
        }
        assert_eq!((t.rows.len(), t.columns(), t.within((9, 9))), (1, 1, (0, 0)));
    }

    #[test]
    fn cells_come_from_spreadsheets_and_go_back() {
        assert_eq!(cells_of("only text\nin lines"), None);
        assert_eq!(cells_of("a\tb\r\nc\t\r\n").unwrap(), rows("a,b|c,"));
        let odd = "a\t\"two\nlines \"\"x\"\"\"\n5\" pipe\tb";
        let cells = cells_of(odd).unwrap();
        assert_eq!(cells, [["a", "two\nlines \"x\""], ["5\" pipe", "b"]]);
        let mut t = Table::new(cells.clone());
        assert_eq!(cells_of(&t.text()).unwrap(), cells);
        t.fill((1, 1), &rows("1,2|3,4"));
        assert_eq!((t.rows.len(), t.columns(), t.rows[2][2].as_str()), (3, 3, "4"));
        assert_eq!(t.rows[0][2], "");
        assert_eq!(t.aligns, [TextAlign::Left, TextAlign::Left, TextAlign::Right], "only where all are numbers");
        t.fill((0, 0), &vec![vec!["x".into(); 50]; 900]);
        assert_eq!((t.rows.len(), t.columns()), (MOST_ROWS, MOST_COLUMNS));
    }

    #[test]
    fn numbers_are_on_the_right() {
        let t = Table::new(rows("Name,Price,Note|Loop,€ 25,-|Rocks,1.200,"));
        assert_eq!(t.aligns, [TextAlign::Left, TextAlign::Right, TextAlign::Left]);
    }

    #[test]
    fn tables_are_the_same_after_being_kept() {
        let mut t = Table::new(rows("a,b,c|1,2,3"));
        t.move_border(0, 0.11);
        t.stripes = true;
        let kept = Table::of(&t.value()).unwrap();
        assert_eq!((kept.value(), kept.rows), (t.value(), t.rows));
        let odd = json!({"table": [["a", 5], "x", []], "widths": [-4, 1e300], "aligns": [9], "size": -1, "tone": 99});
        let t = Table::of(&odd).unwrap();
        assert_eq!((t.rows, t.size), (rows("a,|,"), 4.0));
        assert!(t.widths.iter().all(|w| *w > 0.0) && (t.widths.iter().sum::<f64>() - 1.0).abs() < 0.001);
    }
}
