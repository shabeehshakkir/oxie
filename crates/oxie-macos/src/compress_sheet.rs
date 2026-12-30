//! Makes a smaller copy of the PDF. The sizes on the sheet are real: each copy is made while the
//! user is still choosing, and the one that is picked only has to be put in its place.

use std::cell::RefCell;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSTextAlignment, NSTextField, NSWorkspace};
use objc2_foundation::{MainThreadMarker, NSArray, NSString, NSURL};
use oxie_core::{PdfEngine, SaveMode};
use oxie_pdfium::{PdfiumEngine, Progress, Quality, compress_pdf, write_pdf};
use parking_lot::Mutex;

use crate::protect_sheet::{Check, HEAD, INSET, PAD, Sheet, WIDTH};
use crate::saving::{Destination, ask_where, tell};
use crate::window::OxieWindowController;

const ROW: f64 = 46.0;
const CHOICES: [(&str, &str); 3] = [
    ("Best quality", "Looks the same, even in print"),
    ("Balanced", "Sharp on screen and good on paper"),
    ("Smallest", "For email. Fine detail in pictures is lost"),
];

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    /// So many bytes.
    Smaller(u64),
    AsSmallAsItGets,
    Failed(String),
}

struct Work {
    source: PathBuf,
    /// The source is a copy made for this, with the latest edits.
    folder: PathBuf,
    password: Option<String>,
    pages: u32,
    original: AtomicUsize,
    chosen: AtomicUsize,
    over: AtomicBool,
    outcomes: Mutex<[Option<Outcome>; 3]>,
    running: Mutex<Option<(usize, Arc<Progress>)>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Work {
    fn file(&self, which: usize) -> PathBuf {
        self.folder.join(format!("{which}.pdf"))
    }

    /// Make the chosen copy first, then the others.
    fn run(&self, engine: &PdfiumEngine, ready: &mpsc::Receiver<Result<(), String>>) {
        let bytes = match ready.recv() {
            Ok(Ok(())) => std::fs::read(&self.source).map_err(|e| e.to_string()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("The PDF was closed.".into()),
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(e) => return *self.outcomes.lock() = std::array::from_fn(|_| Some(Outcome::Failed(e.clone()))),
        };
        self.original.store(bytes.len(), Ordering::Relaxed);
        while !self.over.load(Ordering::Relaxed) {
            let which = {
                let outcomes = self.outcomes.lock();
                let chosen = self.chosen.load(Ordering::Relaxed);
                [chosen, 1, 0, 2].into_iter().find(|&i| outcomes[i].is_none())
            };
            let Some(which) = which else { return };
            let progress = Arc::new(Progress::default());
            *self.running.lock() = Some((which, Arc::clone(&progress)));
            let outcome = self.make(engine, &bytes, which, &progress);
            *self.running.lock() = None;
            // Stopped because another one was chosen; it gets its turn again.
            if !progress.stop.load(Ordering::Relaxed) {
                self.outcomes.lock()[which] = Some(outcome);
            }
        }
    }

    fn make(&self, engine: &PdfiumEngine, bytes: &[u8], which: usize, progress: &Progress) -> Outcome {
        let password = self.password.as_deref();
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(small) = compress_pdf(bytes, password, Quality::ALL[which], progress).map_err(|e| e.to_string())?
            else {
                return Ok(Outcome::AsSmallAsItGets);
            };
            let file = self.file(which);
            std::fs::write(&file, &small).map_err(|e| e.to_string())?;
            // A copy that does not open again must never reach the user.
            let pages = engine.open_file(&file, password).map_err(|e| e.to_string())?.page_count();
            if pages != self.pages {
                return Err("The copy was not complete.".to_string());
            }
            Ok(Outcome::Smaller(small.len() as u64))
        }));
        made.unwrap_or_else(|_| Err("Something went wrong inside Oxie.".into())).unwrap_or_else(Outcome::Failed)
    }

    fn choose(&self, which: usize) {
        self.chosen.store(which, Ordering::Relaxed);
        let waiting = self.outcomes.lock()[which].is_none();
        if waiting
            && let Some((running, progress)) = self.running.lock().as_ref()
            && *running != which
        {
            progress.stop.store(true, Ordering::Relaxed);
        }
    }

    fn stop(&self) {
        self.over.store(true, Ordering::Relaxed);
        if let Some((_, progress)) = self.running.lock().as_ref() {
            progress.stop.store(true, Ordering::Relaxed);
        }
    }

    /// What stands beside a choice.
    fn size_text(&self, which: usize) -> String {
        match &self.outcomes.lock()[which] {
            Some(Outcome::Smaller(size)) => size_name(*size),
            Some(Outcome::AsSmallAsItGets) => "No smaller".into(),
            Some(Outcome::Failed(_)) => "–".into(),
            None => match self.running.lock().as_ref() {
                Some((running, p)) if *running == which => format!("{}%", p.done.load(Ordering::Relaxed) / 10),
                _ => "…".into(),
            },
        }
    }

    fn verdict(&self, which: usize) -> Result<String, String> {
        let original = self.original.load(Ordering::Relaxed) as u64;
        match &self.outcomes.lock()[which] {
            Some(Outcome::Smaller(size)) => {
                Ok(format!("{}% smaller. It was {}.", saved_percent(original, *size), size_name(original)))
            }
            Some(Outcome::AsSmallAsItGets) => Err("This PDF is already as small as it gets.".into()),
            Some(Outcome::Failed(why)) => Err(why.clone()),
            None => Err("Making the copies…".into()),
        }
    }
}

fn saved_percent(original: u64, size: u64) -> u64 {
    // Never says 100, and never 0 for something that was gained.
    (original.saturating_sub(size) * 100 / original.max(1)).clamp(1, 99)
}

/// The way Finder says it.
fn size_name(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

/// Offer smaller copies of the document, and save the one that is chosen.
pub fn export(ctrl: &Rc<RefCell<OxieWindowController>>) {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("oxie-compress-{}-{count}", std::process::id()));
    let (window, stem, signed, work, engine, ready) = {
        let c = ctrl.borrow();
        if c.window.attachedSheet().is_some() {
            return;
        }
        if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&folder) {
            return tell(&c.window, "The PDF was not compressed.", &e.to_string());
        }
        let edited = c.has_unsaved_changes();
        let mut st = c.state.borrow_mut();
        let source = if edited { folder.join("source.pdf") } else { st.path.clone() };
        let (tell_ready, ready) = mpsc::channel();
        if edited {
            // The worker writes out the edited document first.
            st.copies.push((source.clone(), Box::new(move |done| drop(tell_ready.send(done)))));
            st.submit_save(SaveMode::WorkingCopy { path: source.clone() });
        } else {
            let _ = tell_ready.send(Ok(()));
        }
        let work = Arc::new(Work {
            source,
            folder,
            password: st.password.clone(),
            pages: st.page_count(),
            original: AtomicUsize::new(st.file_size_bytes as usize),
            chosen: AtomicUsize::new(1),
            over: AtomicBool::new(false),
            outcomes: Mutex::default(),
            running: Mutex::new(None),
        });
        let stem = st.path.file_stem().map_or_else(|| "Document".into(), |s| s.to_string_lossy().into_owned());
        let engine = st.shared.borrow().pdf_engine.clone();
        (c.window.clone(), stem, !st.signatures.is_empty(), work, engine, ready)
    };
    let working = Arc::clone(&work);
    let _ = std::thread::Builder::new().name("oxie-compress".into()).spawn(move || working.run(&engine, &ready));

    let chosen = choose(MainThreadMarker::from(&*window), &window, signed, &work);
    work.stop();
    let Some(chosen) = chosen else { return };
    let (Some(Outcome::Smaller(size)), original) =
        (work.outcomes.lock()[chosen].clone(), work.original.load(Ordering::Relaxed) as u64)
    else {
        return;
    };
    let ctrl = ctrl.clone();
    let name = format!("{stem} compressed.pdf");
    let from = ctrl.borrow().state.borrow().path.clone();
    let to = Destination { folder: crate::new_pdf::home(&from), ..Destination::pdf(&name) };
    ask_where(&window.clone(), &to, move |to| {
        let Some(to) = to else { return };
        match std::fs::read(work.file(chosen)).map_err(Into::into).and_then(|bytes| write_pdf(&bytes, &to)) {
            Ok(()) => {
                let c = ctrl.borrow();
                c.state.borrow_mut().status_flash =
                    Some(format!("Saved a copy that is {}% smaller", saved_percent(original, size)));
                c.refresh_status();
                show_in_finder(&to);
            }
            Err(e) => tell(&window, "The copy was not saved.", &e.to_string()),
        }
    });
}

fn show_in_finder(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
}

fn choose(mtm: MainThreadMarker, window: &objc2_app_kit::NSWindow, signed: bool, work: &Arc<Work>) -> Option<usize> {
    let sheet = Sheet::new(
        mtm,
        ROW * 3.0 + 16.0,
        "arrow.down.right.and.arrow.up.left",
        "Export Compressed PDF",
        if signed { "Saves a smaller copy, without the signature." } else { "Saves a smaller copy. Text stays sharp." },
        "Save Copy…",
    )?;
    sheet.group(HEAD, ROW * 3.0 + 4.0);
    let mut rows: Vec<(Retained<NSButton>, Retained<NSTextField>)> = Vec::new();
    for (i, (title, detail)) in CHOICES.into_iter().enumerate() {
        let y = HEAD + 2.0 + i as f64 * ROW;
        let button = unsafe { NSButton::radioButtonWithTitle_target_action(&NSString::from_str(title), None, None, mtm) };
        button.setState(if i == 1 { NSControlStateValueOn } else { NSControlStateValueOff });
        button.setToolTip(Some(&NSString::from_str(&format!("Pictures keep up to {} dots per inch", Quality::ALL[i].dpi()))));
        sheet.watch(&button);
        sheet.put(&button, PAD + INSET, y + 5.0, 270.0, 18.0);
        let detail = sheet.label(detail, 11.0, 0.0, &NSColor::secondaryLabelColor());
        sheet.put(&detail, PAD + INSET + 20.0, y + 24.0, 270.0, 15.0);
        let size = sheet.label("", 13.0, 0.0, &NSColor::secondaryLabelColor());
        size.setAlignment(NSTextAlignment::Right);
        size.setFont(Some(&objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(13.0, 0.0)));
        sheet.put(&size, WIDTH - PAD - INSET - 100.0, y + 14.0, 100.0, 17.0);
        rows.push((button, size));
    }
    let picked = |rows: &[(Retained<NSButton>, Retained<NSTextField>)]| {
        rows.iter().position(|r| r.0.state() == NSControlStateValueOn).unwrap_or(1)
    };
    let check: Check = {
        let (rows, work) = (rows.clone(), Arc::clone(work));
        Box::new(move || {
            let which = picked(&rows);
            work.choose(which);
            for (i, (_, size)) in rows.iter().enumerate() {
                size.setStringValue(&NSString::from_str(&work.size_text(i)));
                let color = if i == which { NSColor::labelColor() } else { NSColor::secondaryLabelColor() };
                size.setTextColor(Some(&color));
            }
            work.verdict(which)
        })
    };
    sheet.run_watching(window, check).then(|| picked(&rows))
}

#[cfg(test)]
mod tests {
    use super::{saved_percent, size_name};

    #[test]
    fn sizes_read_well() {
        assert_eq!(size_name(1), "1 KB");
        assert_eq!(size_name(937_000), "937 KB");
        assert_eq!(size_name(21_886_532), "21.9 MB");
        assert_eq!(saved_percent(1000, 999), 1);
        assert_eq!(saved_percent(1_000_000, 1), 99);
        assert_eq!(saved_percent(0, 0), 1);
    }
}
