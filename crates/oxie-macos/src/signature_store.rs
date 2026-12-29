//! The user's own signatures, kept on this Mac only and readable only by them.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oxie_core::SignatureArt;

/// The menu stays short.
const MOST: usize = 8;

fn file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Oxie/signatures.txt"))
}

/// Newest first.
pub fn load() -> Vec<Arc<SignatureArt>> {
    file().map(|f| load_from(&f)).unwrap_or_default()
}

pub fn add(art: Arc<SignatureArt>) -> std::io::Result<()> {
    let mut all = load();
    all.insert(0, art);
    all.truncate(MOST);
    save(&all)
}

pub fn remove(index: usize) -> std::io::Result<()> {
    let mut all = load();
    if index < all.len() {
        all.remove(index);
    }
    save(&all)
}

fn save(all: &[Arc<SignatureArt>]) -> std::io::Result<()> {
    let file = file().ok_or(std::io::ErrorKind::NotFound)?;
    save_to(&file, all)
}

fn load_from(file: &Path) -> Vec<Arc<SignatureArt>> {
    let text = fs::read_to_string(file).unwrap_or_default();
    text.lines().filter_map(SignatureArt::decode).map(Arc::new).collect()
}

fn save_to(file: &Path, all: &[Arc<SignatureArt>]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let text: String = all.iter().map(|a| a.encode() + "\n").collect();
    write_private(file, text.as_bytes())
}

/// Replace `file` in one step, readable only by the user.
pub fn write_private(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = file.with_file_name(name);
    let written = (|| {
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&temporary, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_kept_private_and_come_back_unchanged() {
        let dir = std::env::temp_dir().join(format!("oxie-signatures-{}", std::process::id()));
        let file = dir.join("signatures.txt");
        let art = Arc::new(SignatureArt::from_strokes(&[vec![(0.0, 0.0), (30.0, 9.0), (80.0, 2.0)]], 3.0).unwrap());
        save_to(&file, &[art.clone(), art.clone()]).unwrap();
        assert_eq!(load_from(&file), [art.clone(), art]);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
