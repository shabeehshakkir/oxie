mod bindings;
mod document;
mod edit;
mod form;
mod markup;
mod raster;
mod render;
mod shape;
mod signature;
mod text;

use std::path::Path;
use std::sync::Arc;

use oxie_core::{EngineError, PdfDocumentSession, PdfEngine};

pub use bindings::PdfiumLib;
pub use document::PdfiumDocumentSession;

/// PDFium-backed implementation of [`PdfEngine`].
/// Loads `libpdfium.dylib` dynamically and initializes it once per process.
#[derive(Clone)]
pub struct PdfiumEngine {
    lib: Arc<PdfiumLib>,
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
