//! Prints with the Mac's own print panel. PDFKit draws the pages, highlights and forms included.

use std::cell::RefCell;
use std::path::Path;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{NSPrintInfo, NSPrintPanelOptions, NSWindow};
use objc2_foundation::{MainThreadMarker, NSCopying as _, NSData, NSDataReadingOptions, NSString};
use objc2_pdf_kit::{PDFDocument, PDFPrintScalingMode};

thread_local! {
    /// The document being printed, which has to stay while the panel is open.
    static PRINTING: RefCell<Option<Retained<PDFDocument>>> = const { RefCell::new(None) };
}

/// Show the print panel for the PDF at `file`. `password` is asked for one until it fits.
pub fn print(
    mtm: MainThreadMarker,
    window: &NSWindow,
    file: &Path,
    title: &str,
    mut password: impl FnMut(bool) -> Option<String>,
) -> Result<(), String> {
    let path = NSString::from_str(&file.to_string_lossy());
    let data = NSData::dataWithContentsOfFile_options_error(&path, NSDataReadingOptions::MappedIfSafe)
        .map_err(|e| e.localizedDescription().to_string())?;
    let document = unsafe { PDFDocument::initWithData(PDFDocument::alloc(), &data) }
        .ok_or("The PDF could not be read.")?;
    let mut again = false;
    while unsafe { document.isLocked() } {
        let Some(typed) = password(again) else { return Ok(()) };
        unsafe { document.unlockWithPassword(&NSString::from_str(&typed)) };
        again = true;
    }
    if !unsafe { document.allowsPrinting() } {
        return Err("Whoever protected this PDF does not allow printing it.".into());
    }
    let info = NSPrintInfo::sharedPrintInfo().copy();
    let operation = unsafe {
        document.printOperationForPrintInfo_scalingMode_autoRotate(
            Some(&info),
            PDFPrintScalingMode::PageScaleDownToFit,
            true,
            mtm,
        )
    }
    .ok_or("The PDF could not be prepared for printing.")?;
    operation.setJobTitle(Some(&NSString::from_str(title)));
    let panel = operation.printPanel();
    panel.setOptions(
        panel.options()
            | NSPrintPanelOptions::ShowsPaperSize
            | NSPrintPanelOptions::ShowsOrientation
            | NSPrintPanelOptions::ShowsScaling,
    );
    PRINTING.set(Some(document));
    unsafe {
        operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(window, None, None, std::ptr::null_mut());
    }
    Ok(())
}
