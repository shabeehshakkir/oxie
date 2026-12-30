//! Links that open a PDF at a page, such as `oxie://open/1f0c…?page=4&at=72,310`.
//!
//! A link holds a number for the PDF and not where it is, as that would tell others about the
//! user's folders. Which file a number stands for is kept in Application Support.

use std::fs;
use std::path::{Path, PathBuf};

use oxie_core::{PageIndex, PagePoint};

use crate::library::{file_name, join_fields, split_fields, write_whole};
use crate::library_list::Place;
use crate::recent::{load_recent, path_hash, support_dir};

const START: &str = "oxie://open/";

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    id: u64,
    pub place: Place,
}

fn store_path() -> Option<PathBuf> {
    Some(support_dir()?.join("links.tsv"))
}

fn load() -> Vec<(u64, PathBuf)> {
    let text = store_path().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
    let row = |line: &str| {
        let [id, path] = split_fields(line).try_into().ok()?;
        Some((u64::from_str_radix(&id, 16).ok()?, path.into()))
    };
    text.lines().filter_map(row).collect()
}

fn save(rows: &[(u64, PathBuf)]) {
    if let Some(file) = store_path() {
        let lines: Vec<_> = rows.iter().map(|(i, p)| join_fields(&[&format!("{i:016x}"), &p.to_string_lossy()])).collect();
        write_whole(&file, &lines.join("\n"));
    }
}

/// A link to a place in a PDF, which will be found again from now on.
pub fn make(path: &Path, page: PageIndex, point: Option<PagePoint>) -> String {
    write(&Link { id: id_of(path), place: Place { page, point, find: None } })
}

/// Makes links to many places in one PDF.
pub fn maker(path: &Path) -> impl Fn(u32, PagePoint) -> String + use<> {
    let id = id_of(path);
    move |page, point| write(&Link { id, place: Place { page: PageIndex::new(page), point: Some(point), find: None } })
}

/// The number that stands for a PDF from now on.
fn id_of(path: &Path) -> u64 {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut rows = load();
    match rows.iter().find(|r| r.1 == path) {
        Some(row) => row.0,
        None => {
            let id = path_hash(&path);
            rows.retain(|r| r.0 != id);
            rows.push((id, path));
            save(&rows);
            id
        }
    }
}

fn write(link: &Link) -> String {
    let at = link.place.point.map(|p| format!("&at={:.0},{:.0}", p.x, p.y)).unwrap_or_default();
    format!("{START}{:016x}?page={}{at}", link.id, link.place.page.0 + 1)
}

pub fn parse(url: &str) -> Option<Link> {
    let (id, query) = url.strip_prefix(START)?.split_once('?')?;
    let value = |name: &str| query.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='));
    let page: u32 = value("page")?.parse().ok()?;
    let point = value("at").and_then(|at| {
        let at = at.replace("%2C", ",");
        let (x, y) = at.split_once(',')?;
        let point = PagePoint::new(x.parse().ok()?, y.parse().ok()?);
        (point.x.is_finite() && point.y.is_finite()).then_some(point)
    });
    let place = Place { page: PageIndex::new(page.checked_sub(1)?), point, find: None };
    Some(Link { id: u64::from_str_radix(id.trim_end_matches('/'), 16).ok()?, place })
}

/// The PDF of a link. One that was moved is looked for by its name among the known PDFs.
pub fn find(link: &Link) -> Option<PathBuf> {
    let mut rows = load();
    let row = rows.iter_mut().find(|r| r.0 == link.id)?;
    if row.1.exists() {
        return Some(row.1.clone());
    }
    let name = file_name(&row.1);
    let known = load_recent().into_iter().map(|r| r.path).chain(crate::library_scan::known_files());
    let moved = known.into_iter().find(|p| file_name(p) == name && p.exists())?;
    row.1.clone_from(&moved);
    save(&rows);
    Some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_read_back_and_odd_ones_refused() {
        let place = Place { page: PageIndex::new(3), point: Some(PagePoint::new(72.0, 310.0)), find: None };
        let link = Link { id: 0x1f, place };
        let url = write(&link);
        assert_eq!(url, "oxie://open/000000000000001f?page=4&at=72,310");
        assert_eq!(parse(&url), Some(link));
        assert_eq!(parse("oxie://open/1f?page=4").unwrap().place.point, None);
        for bad in ["oxie://open/1f?page=0", "oxie://open/zz?page=1", "oxie://open/1f", "file:///etc/passwd", "oxie://open/1f?at=1,2"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse("oxie://open/1f?page=1&at=nan,2").unwrap().place.point, None);
    }
}
