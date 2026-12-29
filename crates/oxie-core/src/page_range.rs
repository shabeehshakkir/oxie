//! Page range and split-group parsing for extracting, inserting, and splitting PDFs.

use crate::document::PageIndex;

/// Parse a 1-based page specification like `"1-3, 5, 8-end"` or `"all"` into 0-based `PageIndex`es.
/// Preserves the order requested by the user.
pub fn parse_page_ranges(spec: &str, total_pages: u32) -> Result<Vec<PageIndex>, String> {
    if total_pages == 0 {
        return Err("Document has no pages.".to_string());
    }
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("Enter at least one page number or range (for example: 1-3, 5).".to_string());
    }
    if trimmed.eq_ignore_ascii_case("all") {
        return Ok((0..total_pages).map(PageIndex::new).collect());
    }

    let mut out = Vec::new();
    for raw_token in trimmed.split(',') {
        let token = raw_token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((a_raw, b_raw)) = token.split_once('-') {
            let start = parse_page_num(a_raw.trim(), total_pages)?;
            let end = parse_page_num(b_raw.trim(), total_pages)?;
            if start > end {
                return Err(format!("Range '{token}' starts after it ends."));
            }
            for p in start..=end {
                out.push(PageIndex::new(p - 1));
            }
        } else {
            let p = parse_page_num(token, total_pages)?;
            out.push(PageIndex::new(p - 1));
        }
    }

    if out.is_empty() {
        return Err("Enter at least one page number or range (for example: 1-3, 5).".to_string());
    }
    Ok(out)
}

/// Parse split groups separated by `;` (for example `"1-3; 4-6; 7-end"`).
/// If no `;` is present, each comma-separated item becomes its own output PDF group.
pub fn parse_split_groups(spec: &str, total_pages: u32) -> Result<Vec<Vec<PageIndex>>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("Enter page ranges to split (for example: 1-3; 4-6).".to_string());
    }
    let sep = if trimmed.contains(';') { ';' } else { ',' };
    let mut groups = Vec::new();
    for part in trimmed.split(sep) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        groups.push(parse_page_ranges(p, total_pages)?);
    }
    if groups.is_empty() {
        return Err("Enter at least one page group to split.".to_string());
    }
    Ok(groups)
}

/// Partition `0..total_pages` into consecutive chunks of `chunk_size` pages each.
pub fn split_every_n(total_pages: u32, chunk_size: u32) -> Vec<Vec<PageIndex>> {
    if total_pages == 0 {
        return Vec::new();
    }
    let step = chunk_size.max(1) as usize;
    let all: Vec<PageIndex> = (0..total_pages).map(PageIndex::new).collect();
    all.chunks(step).map(|c| c.to_vec()).collect()
}

fn parse_page_num(token: &str, total_pages: u32) -> Result<u32, String> {
    if token.eq_ignore_ascii_case("end") || token.eq_ignore_ascii_case("last") {
        return Ok(total_pages);
    }
    let num: u32 = token
        .parse()
        .map_err(|_| format!("'{token}' is not a valid page number."))?;
    if num == 0 || num > total_pages {
        return Err(format!(
            "Page {num} is out of range (document has {total_pages} page(s))."
        ));
    }
    Ok(num)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_ranges_and_end() {
        let pages = parse_page_ranges("1-3, 5, 8-end", 10).unwrap();
        let nums: Vec<u32> = pages.iter().map(|p| p.0 + 1).collect();
        assert_eq!(nums, vec![1, 2, 3, 5, 8, 9, 10]);
    }

    #[test]
    fn parses_all_and_rejects_bad_ranges() {
        assert_eq!(parse_page_ranges("all", 4).unwrap().len(), 4);
        assert!(parse_page_ranges("", 4).is_err());
        assert!(parse_page_ranges("4-2", 4).is_err());
        assert!(parse_page_ranges("0", 4).is_err());
        assert!(parse_page_ranges("5", 4).is_err());
    }

    #[test]
    fn parses_split_groups_semicolon_and_comma() {
        let semi = parse_split_groups("1-2; 3, 5; 6-end", 7).unwrap();
        assert_eq!(semi.len(), 3);
        assert_eq!(semi[0].len(), 2);
        assert_eq!(semi[1].len(), 2);
        assert_eq!(semi[2].len(), 2);

        let comma = parse_split_groups("1-2, 3-4", 4).unwrap();
        assert_eq!(comma.len(), 2);
    }

    #[test]
    fn splits_every_n_pages() {
        let groups = split_every_n(5, 2);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].len(), 2);
        assert_eq!(groups[1].len(), 2);
        assert_eq!(groups[2].len(), 1);
    }
}
