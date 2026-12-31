mod lock;
mod bindings;
mod compress;
mod control;
mod document;
mod edit;
mod form;
mod markup;
mod ocr;
mod picture;
mod raster;
mod redact_content;
mod render;
mod security;
mod shape;
mod signature;
mod text;
mod word;

use std::path::Path;
use std::sync::Arc;

use oxie_core::{DocumentCommand, EngineError, PdfDocumentSession, PdfEngine};

pub use bindings::PdfiumLib;
pub use compress::{Progress, Quality, compress_pdf};
pub use document::PdfiumDocumentSession;
pub use security::{encrypt_pdf_bytes, scrub_pdf_bytes};

/// PDFium-backed implementation of [`PdfEngine`].
/// Loads `libpdfium.dylib` dynamically and initializes it once per process.
#[derive(Clone)]
pub struct PdfiumEngine {
    lib: Arc<PdfiumLib>,
}

/// Put a finished PDF at `dest` in one step.
pub fn write_pdf(bytes: &[u8], dest: &Path) -> Result<(), EngineError> {
    edit::atomic_write_pdf(bytes, dest)
}

impl PdfiumEngine {
    /// Load PDFium from the default search path:
    /// 1. `OXIE_PDFIUM_PATH` env var
    /// 2. `<exe_dir>/../Frameworks/libpdfium.dylib` (inside `Oxie.app`)
    /// 3. `<exe_dir>/libpdfium.dylib`
    /// 4. `<workspace>/vendor/pdfium/lib/libpdfium.dylib`
    pub fn load_default() -> Result<Self, EngineError> {
        let lib = PdfiumLib::load_default()?;
        Ok(Self { lib })
    }

    pub fn load_from_path(path: &Path) -> Result<Self, EngineError> {
        let lib = PdfiumLib::load_from_path(path)?;
        Ok(Self { lib })
    }

    pub fn library(&self) -> &Arc<PdfiumLib> {
        &self.lib
    }

    /// Make a new PDF at `dest` whose pages are added by `command`.
    pub fn create_file(&self, command: &DocumentCommand, dest: &Path) -> Result<(), EngineError> {
        let _guard = self.lib.api_lock.lock();
        edit::create_pdf(&self.lib, command, dest)
    }

    /// Merge multiple PDF files in order into a single new PDF written atomically to `dest`.
    pub fn merge_files(
        &self,
        sources: &[std::path::PathBuf],
        dest: &Path,
    ) -> Result<u32, EngineError> {
        let _guard = self.lib.api_lock.lock();
        edit::merge_pdf_files(&self.lib, sources, dest)
    }
}

impl PdfEngine for PdfiumEngine {
    fn open_file(
        &self,
        path: &Path,
        password: Option<&str>,
    ) -> Result<Box<dyn PdfDocumentSession>, EngineError> {
        let session = PdfiumDocumentSession::open_file(Arc::clone(&self.lib), path, password)?;
        Ok(Box::new(session))
    }
}
