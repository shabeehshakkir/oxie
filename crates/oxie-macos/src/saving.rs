//! Saving, saving elsewhere, going back, and what to ask before edits would be lost.
//! Everything is asked on a sheet of the window it is about.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSModalResponse, NSModalResponseOK, NSSavePanel, NSView, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSString, NSURL};
use oxie_core::{DocumentCommand, SaveMode};

use crate::state::{AfterSave, Whereabouts};
use crate::window::OxieWindowController;

type Ctrl = Rc<RefCell<OxieWindowController>>;

/// Larger documents cannot be undone, see the PDF worker.
const UNDO_LIMIT: u64 = 32 * 1024 * 1024;

/// Run `work` once the sheet that led to it is gone.
fn soon(_mtm: MainThreadMarker, work: impl FnOnce() + 'static) {
    struct ForMain<T>(T);
    // SAFETY: Made on the main thread, as the marker shows, and only used there again.
    unsafe impl<T> Send for ForMain<T> {}
    impl<T: FnOnce()> ForMain<T> {
        fn run(self) {
            (self.0)();
        }
    }
    let work = ForMain(work);
    DispatchQueue::main().exec_async(move || work.run());
}

/// Ask on a sheet of `window`. `done` gets the index of the button.
pub fn ask(window: &NSWindow, title: &str, text: &str, buttons: &[&str], done: impl FnOnce(isize) + 'static) {
    if window.attachedSheet().is_some() {
        return;
    }
    let alert = NSAlert::new(MainThreadMarker::from(window));
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    for b in buttons {
        let button = alert.addButtonWithTitle(&NSString::from_str(b));
        if b.starts_with("Don’t") || *b == "Discard" {
            button.setHasDestructiveAction(true);
            button.setKeyEquivalent(&NSString::from_str("d"));
            button.setKeyEquivalentModifierMask(objc2_app_kit::NSEventModifierFlags::Command);
        }
    }
    // The tab has to be in front for its sheet to be seen.
    window.makeKeyAndOrderFront(None);
    let mtm = MainThreadMarker::from(window);
    let (done, sheet) = (Cell::new(Some(done)), alert.window());
    let answered = RcBlock::new(move |answer: NSModalResponse| {
        // Another sheet may follow, and there is room for one.
        sheet.orderOut(None);
        if let Some(done) = done.take() {
            soon(mtm, move || done(answer - NSAlertFirstButtonReturn));
        }
    });
    alert.beginSheetModalForWindow_completionHandler(window, Some(&answered));
}

pub fn tell(window: &NSWindow, title: &str, text: &str) {
    ask(window, title, text, &["OK"], |_| {});
}

/// What to ask for when a file is to be written.
pub struct Destination<'a> {
    pub name: &'a str,
    pub extension: &'a str,
    pub message: &'a str,
    /// Where to begin. The last place that was used if there is none.
    pub folder: Option<&'a Path>,
}

impl<'a> Destination<'a> {
    pub fn pdf(name: &'a str) -> Self {
        Self { name, extension: "pdf", message: "", folder: None }
    }
}

/// Ask where to save on a sheet of `window`. `done` gets nothing if the user changes their mind.
pub fn ask_where(window: &NSWindow, to: &Destination, done: impl FnOnce(Option<PathBuf>) + 'static) {
    ask_where_and(window, to, None, done);
}

/// The same, with something more to choose.
pub fn ask_where_and(
    window: &NSWindow,
    to: &Destination,
    more: Option<&NSView>,
    done: impl FnOnce(Option<PathBuf>) + 'static,
) {
    if window.attachedSheet().is_some() {
        return done(None);
    }
    let panel = NSSavePanel::savePanel(MainThreadMarker::from(window));
    panel.setNameFieldStringValue(&NSString::from_str(to.name));
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str(to.extension)])));
    panel.setCanCreateDirectories(true);
    panel.setAccessoryView(more);
    if !to.message.is_empty() {
        panel.setMessage(Some(&NSString::from_str(to.message)));
    }
    if let Some(folder) = to.folder.filter(|f| f.is_dir()) {
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()))));
    }
    window.makeKeyAndOrderFront(None);
    let mtm = MainThreadMarker::from(window);
    let (done, asked) = (Cell::new(Some(done)), panel.clone());
    let answered = RcBlock::new(move |answer: NSModalResponse| {
        asked.orderOut(None);
        let chosen = (answer == NSModalResponseOK).then(|| asked.URL()?.path()).flatten();
        if let Some(done) = done.take() {
            soon(mtm, move || done(chosen.map(|p| PathBuf::from(p.to_string()))));
        }
    });
    panel.beginSheetModalForWindow_completionHandler(window, &answered);
}

/// Save where the document belongs, after asking what has to be asked first.
pub fn save(ctrl: &Ctrl) {
    let (window, title, place) = {
        let c = ctrl.borrow();
        // Writing an unchanged file again gains nothing and would break a signature in it.
        let edited = c.has_unsaved_changes();
        let st = c.state.borrow();
        if crate::new_pdf::is_untitled(&st.path) {
            drop(st);
            drop(c);
            return save_elsewhere(ctrl, "");
        }
        if !edited {
            return;
        }
        (c.window.clone(), st.title.clone(), st.whereabouts())
    };
    match place {
        Whereabouts::Same => check_signature(ctrl),
        Whereabouts::Moved(path) => {
            follow(ctrl, path);
            check_signature(ctrl);
        }
        Whereabouts::Gone => {
            let message = format!("“{title}” is no longer where it was. Choose where to save it.");
            save_elsewhere(ctrl, &message);
        }
        Whereabouts::Changed => {
            let ctrl = ctrl.clone();
            ask(
                &window,
                &format!("“{title}” was changed by another app."),
                "Saving replaces those changes with yours. Save a copy to keep both.",
                &["Save a Copy…", "Replace", "Cancel"],
                move |choice| match choice {
                    0 => save_elsewhere(&ctrl, ""),
                    1 => check_signature(&ctrl),
                    _ => stay(&ctrl),
                },
            );
        }
    }
}

fn check_signature(ctrl: &Ctrl) {
    let (window, signed) = {
        let c = ctrl.borrow();
        let signed = !c.state.borrow().signatures.is_empty();
        (c.window.clone(), signed)
    };
    if !signed {
        return write(ctrl);
    }
    let ctrl = ctrl.clone();
    ask(
        &window,
        "Saving will break the signature in this PDF.",
        "It was signed as it was, so it no longer counts once the file is changed. Save a copy to keep the signed original.",
        &["Save a Copy…", "Save Anyway", "Cancel"],
        move |choice| match choice {
            0 => save_elsewhere(&ctrl, ""),
            1 => write(&ctrl),
            _ => stay(&ctrl),
        },
    );
}

fn write(ctrl: &Ctrl) {
    let c = ctrl.borrow();
    let mut st = c.state.borrow_mut();
    let path = st.path.clone();
    st.submit_save(SaveMode::SaveInPlace { path });
}

/// Neither close nor quit.
fn stay(ctrl: &Ctrl) {
    ctrl.borrow().state.borrow_mut().after_save = AfterSave::Stay;
    crate::updates::quit_cancelled();
}

/// Save under another name, and go on with that file. The one before stays as it was.
pub fn save_as(ctrl: &Ctrl) {
    save_elsewhere(ctrl, "");
}

fn save_elsewhere(ctrl: &Ctrl, message: &str) {
    let (window, path) = {
        let c = ctrl.borrow();
        c.has_unsaved_changes();
        let path = c.state.borrow().path.clone();
        (c.window.clone(), path)
    };
    let name = path.file_name().map_or_else(|| "Document.pdf".into(), |n| n.to_string_lossy().into_owned());
    let to = Destination { message, folder: crate::new_pdf::home(&path), ..Destination::pdf(&name) };
    let ctrl = ctrl.clone();
    ask_where(&window, &to, move |chosen| match chosen {
        Some(path) => put_at(&ctrl, path),
        None => stay(&ctrl),
    });
}

fn put_at(ctrl: &Ctrl, path: PathBuf) {
    let window = ctrl.borrow().window.clone();
    let mtm = MainThreadMarker::from(&*window);
    let same = |a: &Path, b: &Path| a == b || std::fs::canonicalize(a).ok().is_some_and(|a| Some(a) == std::fs::canonicalize(b).ok());
    let (own, changed) = {
        let c = ctrl.borrow();
        let st = c.state.borrow();
        (st.path.clone(), st.has_changes())
    };
    if !same(&own, &path) && crate::app_delegate::is_open(mtm, &path) {
        stay(ctrl);
        return tell(&window, "That PDF is open in another tab.", "Close it first, or choose another name.");
    }
    if changed {
        ctrl.borrow().state.borrow_mut().submit_save(SaveMode::SaveInPlace { path });
        return;
    }
    if same(&own, &path) {
        return;
    }
    // An exact copy keeps signatures valid.
    match std::fs::read(&own).map_err(Into::into).and_then(|bytes| oxie_pdfium::write_pdf(&bytes, &path)) {
        Ok(()) => {
            let c = ctrl.borrow();
            c.state.borrow_mut().adopt(path);
            c.file_changed_name();
        }
        Err(e) => tell(&window, "The PDF was not saved.", &e.to_string()),
    }
}

/// Go on with the file after it was moved or renamed in Finder.
pub fn follow(ctrl: &Ctrl, path: PathBuf) {
    let c = ctrl.borrow();
    let old = std::mem::take(&mut c.state.borrow_mut().path);
    crate::recent::forget_recent(&old);
    // Where its unsaved edits are kept depends on the name.
    if let Some(drafts) = crate::drafts::all() {
        drafts.forget(&old);
    }
    let mut st = c.state.borrow_mut();
    st.path = old;
    st.adopt(path);
    st.draft_due |= st.is_dirty;
    drop(st);
    c.file_changed_name();
}

/// Go back to what is in the file.
pub fn revert(ctrl: &Ctrl) {
    let (window, title, size, place) = {
        let c = ctrl.borrow();
        let edited = c.has_unsaved_changes();
        let st = c.state.borrow();
        let place = st.whereabouts();
        if !edited && place != Whereabouts::Changed {
            return;
        }
        (c.window.clone(), st.title.clone(), st.file_size_bytes, place)
    };
    if place == Whereabouts::Gone {
        return tell(&window, &format!("“{title}” is no longer where it was."), "There is no saved version to go back to.");
    }
    let go_back = |ctrl: &Ctrl| {
        let c = ctrl.borrow();
        let mut st = c.state.borrow_mut();
        let path = st.path.clone();
        st.note_file();
        st.submit_command(DocumentCommand::ReplaceWith { path, saved: true });
    };
    // Undo brings the edits back, so there is nothing to ask.
    if size <= UNDO_LIMIT {
        return go_back(ctrl);
    }
    let ctrl = ctrl.clone();
    ask(
        &window,
        &format!("Go back to the saved version of “{title}”?"),
        "Your edits since then will be lost.",
        &["Revert", "Cancel"],
        move |choice| {
            if choice == 0 {
                go_back(&ctrl);
            }
        },
    );
}

/// The window is to close, but has unsaved edits.
pub fn ask_before_closing(ctrl: &Ctrl) {
    let (window, title) = {
        let c = ctrl.borrow();
        let st = c.state.borrow();
        if st.after_save != AfterSave::Stay {
            return; // Being saved already.
        }
        (c.window.clone(), st.title.clone())
    };
    let ctrl = ctrl.clone();
    ask(
        &window,
        &format!("Do you want to save your changes to “{title}”?"),
        "Your edits, highlights and notes will be lost if you don’t save them.",
        &["Save", "Don’t Save", "Cancel"],
        move |choice| match choice {
            0 => {
                ctrl.borrow().state.borrow_mut().after_save = AfterSave::Close;
                save(&ctrl);
            }
            1 => {
                let window = {
                    let c = ctrl.borrow();
                    c.state.borrow().throw_away();
                    c.window.clone()
                };
                drop(ctrl);
                window.close();
            }
            _ => {}
        },
    );
}

/// Bring back edits that were never saved.
pub fn restore(ctrl: &Ctrl) {
    let (window, title, draft) = {
        let c = ctrl.borrow();
        let st = c.state.borrow();
        let Some(draft) = crate::drafts::all().and_then(|d| d.take(&st.path)) else { return };
        (c.window.clone(), st.title.clone(), draft)
    };
    let bring_back = move |ctrl: &Ctrl| {
        let command = DocumentCommand::ReplaceWith { path: draft.file, saved: false };
        ctrl.borrow().state.borrow_mut().submit_command(command);
    };
    if draft.fits {
        return bring_back(ctrl);
    }
    let ctrl = ctrl.clone();
    ask(
        &window,
        &format!("Bring back your unsaved edits to “{title}”?"),
        "They may not fit the PDF as it is now. It is not changed until you save.",
        &["Bring Back", "Discard"],
        move |choice| {
            if choice == 0 {
                bring_back(&ctrl);
            } else {
                ctrl.borrow().state.borrow().forget_draft();
            }
        },
    );
}
