//! Designs are kept as they are changed, each in a folder of its own with its pictures.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::AnyThread;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
};
use objc2_foundation::{NSDictionary, NSFileManager, NSRect, NSSize, NSString, NSURL};
use oxie_core::design::{Brand, Design};

use crate::design_draw::rect;
use crate::recent::support_dir;
use crate::signature_store::write_private;

const FILE: &str = "design.json";
/// Sharp enough to print across a whole page.
const LONGEST: f64 = 2600.0;

fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

fn brand_file() -> Option<PathBuf> {
    Some(support_dir()?.join("brand.json"))
}

/// The colors and fonts that the user chose for all designs.
pub fn brand() -> Brand {
    brand_file().and_then(|f| fs::read_to_string(f).ok()).map(|t| Brand::from_json(&t)).unwrap_or_default()
}

pub fn save_brand(brand: &Brand) {
    if let Some(file) = brand_file().filter(|f| f.parent().is_some_and(prepare))
        && let Err(e) = write_private(&file, brand.to_json().as_bytes())
    {
        tracing::warn!("Could not keep the colors and fonts: {e}");
    }
}

/// A place for a new design. It is only made once there is something to keep.
pub fn new_folder() -> Option<PathBuf> {
    Some(support_dir()?.join("designs").join(format!("{:x}", now())))
}

pub struct Kept {
    pub folder: PathBuf,
    pub design: Design,
    changed: SystemTime,
}

/// The user's designs, the last one changed first.
pub fn all() -> Vec<Kept> {
    let Some(folder) = support_dir().map(|d| d.join("designs")) else { return Vec::new() };
    all_in(&folder)
}

fn all_in(folder: &Path) -> Vec<Kept> {
    let read = |folder: PathBuf| {
        let file = folder.join(FILE);
        let design = Design::from_json(&fs::read_to_string(&file).ok()?)?;
        Some(Kept { folder, design, changed: fs::metadata(file).ok()?.modified().ok()? })
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries.filter_map(|e| read(e.path())).collect();
    found.sort_by_key(|k| std::cmp::Reverse(k.changed));
    found
}

fn prepare(folder: &Path) -> bool {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(folder).is_ok()
}

pub fn save(folder: &Path, design: &Design) -> bool {
    prepare(folder) && write_private(&folder.join(FILE), design.to_json().as_bytes()).is_ok()
}

/// Remove pictures that are no longer used. Only when nothing can be undone any more.
pub fn tidy(folder: &Path, design: &Design) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("picture-") && !design.files().any(|f| f == name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Move a design to the Trash.
pub fn discard(folder: &Path) -> bool {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None).is_ok()
}

/// Keep a copy of a picture with the design. Gives its name and size.
pub fn add_picture(folder: &Path, image: &NSImage) -> Option<(String, NSSize)> {
    let mut size = image.size();
    let mut clear = false;
    for rep in image.representations().iter() {
        clear |= rep.hasAlpha();
        // A picture made for a sharp screen has more pixels than its size says.
        if rep.pixelsWide() as f64 > size.width {
            size = NSSize::new(rep.pixelsWide() as f64, rep.pixelsHigh() as f64);
        }
    }
    let k = (LONGEST / size.width.max(size.height)).min(1.0);
    let (w, h) = ((size.width * k).round(), (size.height * k).round());
    if !(w >= 1.0 && h >= 1.0) {
        return None;
    }
    // SAFETY: AppKit provides the memory, and the numbers describe RGBA with 8 bits each.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w as isize,
            h as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            w as isize * 4,
            32,
        )
    }?;
    let drawing = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&drawing));
    image.drawInRect_fromRect_operation_fraction(rect(0.0, 0.0, w, h), NSRect::ZERO, NSCompositingOperation::Copy, 1.0);
    drawing.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    let (kind, ending) = if clear { (NSBitmapImageFileType::PNG, "png") } else { (NSBitmapImageFileType::JPEG, "jpg") };
    // SAFETY: There are no properties.
    let data = unsafe { bitmap.representationUsingType_properties(kind, &NSDictionary::new()) }?;
    let name = format!("picture-{:x}.{ending}", now());
    (prepare(folder) && write_private(&folder.join(&name), &data.to_vec()).is_ok()).then_some((name, NSSize::new(w, h)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxie_core::design::{Part, layouts};

    #[test]
    fn designs_are_kept_with_their_pictures() {
        let all_of_them = std::env::temp_dir().join(format!("oxie-designs-{}", std::process::id()));
        let folder = all_of_them.join("a");
        let mut design = layouts(false).remove(1).0;
        let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/OxieIcon.png");
        let icon = NSString::from_str(&icon.to_string_lossy());
        let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &icon).unwrap();
        let (name, size) = add_picture(&folder, &image).unwrap();
        assert!(size.width > 100.0 && name.ends_with(".png"), "{name}: the icon has clear corners");
        design.pages[0].items[0].part = Part::picture(Some(name.clone()), 0);
        assert!(save(&folder, &design));
        fs::write(folder.join("picture-0.jpg"), "unused").unwrap();
        tidy(&folder, &design);
        assert!(folder.join(name).exists() && !folder.join("picture-0.jpg").exists());
        // Something that is not a design is passed over.
        fs::create_dir_all(all_of_them.join("b")).unwrap();
        fs::write(all_of_them.join("b").join(FILE), "?").unwrap();
        let kept = all_in(&all_of_them);
        assert_eq!((kept.len(), kept[0].design.to_json()), (1, design.to_json()));
        fs::remove_dir_all(all_of_them).unwrap();
    }
}
