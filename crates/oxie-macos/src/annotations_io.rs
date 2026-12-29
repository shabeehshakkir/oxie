//! Lossless per-document persistence for highlights and study notes in
//! `~/Library/Application Support/Oxie/annotations/<hash>.tsv`.

use std::fs;
use std::path::{Path, PathBuf};

use oxie_core::{HighlightColor, PageIndex, PageRect, StudyAnnotation};

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn store_file_for(doc_path: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let canon = fs::canonicalize(doc_path).unwrap_or_else(|_| doc_path.to_path_buf());
    let hash = fnv1a_64(canon.to_string_lossy().as_bytes());
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Oxie")
            .join("annotations")
            .join(format!("{hash:016x}.tsv")),
    )
}

pub fn load_annotations(doc_path: &Path) -> Vec<StudyAnnotation> {
    let Some(file) = store_file_for(doc_path) else {
        return Vec::new();
    };
    load_annotations_from(&file)
}

pub fn save_annotations(doc_path: &Path, items: &[StudyAnnotation]) {
    if let Some(file) = store_file_for(doc_path) {
        save_annotations_to(&file, items);
    }
}

pub fn load_annotations_from(file: &Path) -> Vec<StudyAnnotation> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(id_s), Some(page_s), Some(col_s), Some(ts_s), Some(rects_s), Some(q_s), Some(n_s)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let (Ok(id), Ok(page), Ok(col), Ok(created_unix)) = (
            id_s.parse::<u64>(),
            page_s.parse::<u32>(),
            col_s.parse::<u8>(),
            ts_s.parse::<u64>(),
        ) else {
            continue;
        };
        let rects = decode_rects(rects_s);
        out.push(StudyAnnotation {
            id,
            page: PageIndex::new(page),
            rects,
            quote: unescape(q_s),
            note: unescape(n_s),
            color: HighlightColor::from_u8(col),
            created_unix,
        });
    }
    out
}

pub fn save_annotations_to(file: &Path, items: &[StudyAnnotation]) {
    if items.is_empty() {
        let _ = fs::remove_file(file);
        return;
    }
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut out = String::new();
    for a in items {
        let rects_s = encode_rects(&a.rects);
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            a.id,
            a.page.0,
            a.color.to_u8(),
            a.created_unix,
            rects_s,
            escape(&a.quote),
            escape(&a.note),
        ));
    }
    let _ = fs::write(file, out);
}

fn encode_rects(rects: &[PageRect]) -> String {
    rects
        .iter()
        .map(|r| format!("{:.2},{:.2},{:.2},{:.2}", r.x, r.y, r.width, r.height))
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_rects(raw: &str) -> Vec<PageRect> {
    raw.split(';')
        .filter(|s| !s.is_empty())
        .filter_map(|chunk| {
            let mut it = chunk.split(',');
            let x = it.next()?.parse::<f32>().ok()?;
            let y = it.next()?.parse::<f32>().ok()?;
            let w = it.next()?.parse::<f32>().ok()?;
            let h = it.next()?.parse::<f32>().ok()?;
            Some(PageRect::new(x, y, w, h))
        })
        .collect()
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_roundtrip_multiline_and_tabs() {
        let dir = std::env::temp_dir().join(format!("oxie_annot_io_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.tsv");

        let items = vec![StudyAnnotation {
            id: 42,
            page: PageIndex::new(3),
            rects: vec![
                PageRect::new(10.5, 20.25, 100.0, 14.5),
                PageRect::new(10.5, 36.0, 55.0, 14.5),
            ],
            quote: "line 1\nline 2\twith\\slash".to_string(),
            note: "Dictionary:\nMeaning here.".to_string(),
            color: HighlightColor::Purple,
            created_unix: 1_700_000_000,
        }];
        save_annotations_to(&file, &items);
        let loaded = load_annotations_from(&file);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, 42);
        assert_eq!(loaded[0].page, PageIndex::new(3));
        assert_eq!(loaded[0].color, HighlightColor::Purple);
        assert_eq!(loaded[0].rects.len(), 2);
        assert_eq!(loaded[0].quote, items[0].quote);
        assert_eq!(loaded[0].note, items[0].note);

        let _ = fs::remove_dir_all(&dir);
    }
}
