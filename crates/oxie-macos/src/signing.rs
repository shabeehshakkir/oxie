//! The signature menu, signing with a certificate, and checking signatures.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSButton, NSControlStateValueOn, NSMenu, NSMenuItem,
    NSModalResponseOK, NSOpenPanel, NSPopUpButton, NSSavePanel, NSSecureTextField, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDate, NSDateFormatter, NSDateFormatterStyle, NSFullUserName, NSObject,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use oxie_core::{InkLayer, SaveMode, SignatureArt, turned, turned_bounds};
use oxie_sign::{Appearance, Identity, Integrity, SignRequest, SignatureReport};

use crate::ink::{menu_image, text_outline};
use crate::placement::{Purpose, scaled};
use crate::signature_pad::{ask_for_signature, plain_text_art};
use crate::signature_row::SignatureRow;
use crate::signature_store;
use crate::state::AfterSave;
use crate::window::OxieWindowController;

type Controller = Rc<RefCell<OxieWindowController>>;

/// A certificate signature on its way into a file.
pub struct SignJob {
    pub identity: Identity,
    pub request: SignRequest,
    /// The document with its latest edits, when those are not in its file yet.
    pub working_copy: Option<PathBuf>,
    pub destination: PathBuf,
}

/// What was chosen, waiting for its place on the page.
pub struct Certifying {
    identity: Identity,
    request: SignRequest,
}

thread_local! {
    /// Certificates opened from a file, for as long as Oxie runs.
    static IMPORTED: RefCell<Vec<Identity>> = const { RefCell::new(Vec::new()) };
}

pub struct SigningIvars {
    controller: RefCell<Weak<RefCell<OxieWindowController>>>,
    certifying: RefCell<Option<Certifying>>,
    /// The saved signature clicked in the menu.
    chosen: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OxieSigningHandler"]
    #[ivars = SigningIvars]
    pub struct SigningHandler;

    unsafe impl NSObjectProtocol for SigningHandler {}

    impl SigningHandler {
        #[unsafe(method(signShowMenu:))]
        fn show_menu(&self, _sender: Option<&AnyObject>) {
            let Some(c) = self.controller() else {
                return;
            };
            let menu = self.menu(!c.borrow().state.borrow().signatures.is_empty());
            let button = c.borrow().highlight_bar.sign_button();
            let below = NSPoint::new(0.0, button.bounds().size.height + 8.0);
            menu.popUpMenuPositioningItem_atLocation_inView(None, below, Some(&button));
        }

        #[unsafe(method(signPick:))]
        fn pick(&self, _sender: Option<&AnyObject>) {
            if let Some(art) = signature_store::load().get(self.ivars().chosen.get()) {
                self.place(art.clone(), true);
            }
        }

        /// The latest signature, or a new one if there is none yet.
        #[unsafe(method(signLatest:))]
        fn latest(&self, _sender: Option<&AnyObject>) {
            match signature_store::load().into_iter().next() {
                Some(art) => self.place(art, true),
                None => self.soon(sel!(signNew:)),
            }
        }

        #[unsafe(method(signForget:))]
        fn forget(&self, _sender: Option<&AnyObject>) {
            let sure = self.ask(
                "Remove this signature from Oxie?",
                "PDFs you have already signed keep it.",
                &["Remove", "Cancel"],
            );
            if sure != 0 {
                return;
            }
            if let Err(e) = signature_store::remove(self.ivars().chosen.get()) {
                self.warn("Your signature could not be removed.", &e.to_string());
            }
        }

        #[unsafe(method(signNew:))]
        fn new_signature(&self, _sender: Option<&AnyObject>) {
            let Some(art) = ask_for_signature(self.mtm()) else {
                return;
            };
            if let Err(e) = signature_store::add(art.clone()) {
                self.warn("Your signature could not be kept for next time.", &e.to_string());
            }
            self.place(art, true);
        }

        #[unsafe(method(signDate:))]
        fn date(&self, _sender: Option<&AnyObject>) {
            if let Some(art) = plain_text_art(&date_text(now(), false)) {
                self.place(art, false);
            }
        }

        #[unsafe(method(signCertificate:))]
        fn certificate(&self, _sender: Option<&AnyObject>) {
            self.start_certificate();
        }

        #[unsafe(method(signReport:))]
        fn report(&self, _sender: Option<&AnyObject>) {
            let Some(c) = self.controller() else {
                return;
            };
            let reports = c.borrow().state.borrow().signatures.clone();
            let (title, text) = describe(&reports);
            self.tell(&title, &text, if reports.iter().any(|r| r.integrity == Integrity::Changed) {
                NSAlertStyle::Warning
            } else {
                NSAlertStyle::Informational
            });
        }

        #[unsafe(method(signFinish:))]
        fn finish(&self, _sender: Option<&AnyObject>) {
            let job = self.controller().and_then(|c| c.borrow().state.borrow_mut().sign_job.take());
            if let Some(job) = job {
                self.run(job);
            }
        }

        #[unsafe(method(signPlaced:))]
        fn placed(&self, _sender: Option<&AnyObject>) {
            self.placed_certificate();
        }

        #[unsafe(method(signConfirmSave:))]
        fn confirm_save(&self, _sender: Option<&AnyObject>) {
            let Some(c) = self.controller() else {
                return;
            };
            let choice = self.ask(
                "Saving will break the signature in this PDF.",
                "It was signed as it was, so it no longer counts once the file is changed. Save a copy to keep the signed original.",
                &["Save a Copy…", "Save Anyway", "Cancel"],
            );
            if choice == 1 {
                c.borrow_mut().save_now();
                return;
            }
            c.borrow().state.borrow_mut().after_save = AfterSave::Stay;
            if choice == 0 {
                OxieWindowController::save_document_as(&c);
            }
        }
    }
);

impl SigningHandler {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(SigningIvars {
            controller: RefCell::new(Weak::new()),
            certifying: RefCell::new(None),
            chosen: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub fn bind(&self, controller: Weak<RefCell<OxieWindowController>>) {
        *self.ivars().controller.borrow_mut() = controller;
    }

    /// Run one of the actions above from the run loop, once nothing holds the controller.
    pub fn soon(&self, action: objc2::runtime::Sel) {
        let nothing: Option<&AnyObject> = None;
        unsafe {
            let _: () = msg_send![self, performSelector: action, withObject: nothing, afterDelay: 0.0_f64];
        }
    }

    pub fn choose(&self, saved: usize) {
        self.ivars().chosen.set(saved);
    }

    fn controller(&self) -> Option<Controller> {
        self.ivars().controller.borrow().upgrade()
    }

    fn ask(&self, title: &str, text: &str, buttons: &[&str]) -> isize {
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(NSAlertStyle::Warning);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(text));
        for b in buttons {
            alert.addButtonWithTitle(&NSString::from_str(b));
        }
        alert.runModal() - NSAlertFirstButtonReturn
    }

    fn tell(&self, title: &str, text: &str, style: NSAlertStyle) {
        let alert = NSAlert::new(self.mtm());
        alert.setAlertStyle(style);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(text));
        alert.runModal();
    }

    fn warn(&self, title: &str, text: &str) {
        self.tell(title, text, NSAlertStyle::Warning);
    }

    fn menu(&self, has_signatures: bool) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let item = |title: &str, action| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(title),
                    action,
                    &NSString::from_str(""),
                )
            };
            unsafe { item.setTarget(Some(self)) };
            item
        };
        let saved = signature_store::load();
        for (i, art) in saved.iter().enumerate() {
            let entry = item(&format!("Signature {}", i + 1), None);
            entry.setView(Some(&SignatureRow::new(self, art.clone(), i)));
            menu.addItem(&entry);
        }
        if !saved.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        menu.addItem(&item("New Signature…", Some(sel!(signNew:))));
        menu.addItem(&item("Today’s Date", Some(sel!(signDate:))));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&item("Sign with Certificate…", Some(sel!(signCertificate:))));
        let check = item("Check Signatures…", Some(sel!(signReport:)));
        check.setEnabled(has_signatures);
        menu.addItem(&check);
        menu
    }

    /// Put `art` on the page, on the signature line if it is a signature and there is one.
    fn place(&self, art: Arc<SignatureArt>, is_signature: bool) {
        let Some(c) = self.controller() else {
            return;
        };
        let c = c.borrow();
        let [r, g, b, _] = c.state.borrow().form_ink_color();
        let view = &c.pdf_view;
        let area = if is_signature { view.signature_area() } else { view.date_area(&art) };
        view.place(Purpose::Mark { art, color: [r, g, b], lifted_from: None }, area);
    }

    fn start_certificate(&self) {
        let Some(c) = self.controller() else {
            return;
        };
        c.borrow().pdf_view.commit_inline_editor(true);
        c.borrow().pdf_view.settle_placement();
        let (path, reports, edited) = {
            let c = c.borrow();
            let st = c.state.borrow();
            (st.path.clone(), st.signatures.clone(), st.has_changes())
        };
        if reports.iter().any(|r| r.locks && r.integrity != Integrity::Changed) {
            self.warn("This PDF can’t be signed again.", &oxie_sign::SignError::Locked.to_string());
            return;
        }
        if edited
            && !reports.is_empty()
            && self.ask(
                "Your edits break the signature already in this PDF.",
                "Undo them first to keep it valid, or carry on and sign the edited version.",
                &["Cancel", "Sign Anyway"],
            ) != 1
        {
            return;
        }
        let Some((identity, request, show, art)) = self.certificate_options(reports.is_empty()) else {
            return;
        };
        let name = request.name.clone();
        let (reason, at) = (request.reason.clone(), request.signed_at);
        *self.ivars().certifying.borrow_mut() = Some(Certifying { identity, request });
        if !show {
            self.placed_certificate();
            return;
        }
        let color = {
            let c = c.borrow();
            let [r, g, b, _] = c.state.borrow().form_ink_color();
            [r, g, b]
        };
        let (layers, size) = certificate_look(art.as_deref(), color, &name, &reason, at);
        // A field made for this in the document comes first.
        let field = std::fs::read(&path).ok().and_then(|f| oxie_sign::empty_signature_field(&f));
        let c = c.borrow();
        let area = field.or_else(|| c.pdf_view.signature_area());
        c.pdf_view.place(Purpose::Certify { layers, size }, area);
    }

    /// The signature is where it should be: ask where to save, then sign.
    fn placed_certificate(&self) {
        let (Some(c), Some(mut chosen)) = (self.controller(), self.ivars().certifying.borrow_mut().take()) else {
            return;
        };
        if let Some((page, rect, degrees, Purpose::Certify { layers, size })) = c.borrow().pdf_view.take_placement() {
            let mut layers = scaled(&layers, rect, size);
            for seg in layers.iter_mut().flat_map(|l| &mut l.segs) {
                *seg = seg.map(|x, y| turned(rect, degrees, (x, y)));
            }
            chosen.request.appearance = Some(Appearance { page, rect: turned_bounds(rect, degrees), layers });
        }
        let source = c.borrow().state.borrow().path.clone();
        let stem = source.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let panel = NSSavePanel::savePanel(self.mtm());
        panel.setTitle(Some(&NSString::from_str("Save the Signed PDF")));
        panel.setNameFieldStringValue(&NSString::from_str(&format!("{stem} signed.pdf")));
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[NSString::from_str("pdf")])));
        if let Some(folder) = source.parent() {
            let url = objc2_foundation::NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
            panel.setDirectoryURL(Some(&url));
        }
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(destination) = panel.URL().and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())) else {
            return;
        };
        if destination == source {
            self.warn("Choose another name.", "The signed PDF is saved as a new file, so that the original is kept.");
            return;
        }
        let edited = c.borrow().state.borrow().has_changes();
        let mut job =
            SignJob { identity: chosen.identity, request: chosen.request, working_copy: None, destination };
        if !edited {
            self.run(job);
            return;
        }
        // The worker writes out the edited document first; `signFinish:` follows.
        let copy = std::env::temp_dir().join(format!("oxie-sign-{}-{}.pdf", std::process::id(), job.request.signed_at));
        job.working_copy = Some(copy.clone());
        let c = c.borrow();
        let mut st = c.state.borrow_mut();
        st.sign_job = Some(job);
        st.submit_save(SaveMode::SaveAs { path: copy });
    }

    fn run(&self, job: SignJob) {
        let Some(c) = self.controller() else {
            return;
        };
        let source = job.working_copy.clone().unwrap_or_else(|| c.borrow().state.borrow().path.clone());
        let file = std::fs::read(&source).map_err(|e| e.to_string());
        if let Some(copy) = &job.working_copy {
            let _ = std::fs::remove_file(copy);
        }
        let signed = file
            .and_then(|f| oxie_sign::sign(&f, &job.request, &job.identity).map_err(|e| e.to_string()))
            .and_then(|f| write_signed(&job.destination, &f).map_err(|e| e.to_string()));
        match signed {
            Ok(()) => {
                let open = c.borrow().open_file.clone();
                open(job.destination);
            }
            Err(e) => self.warn("The PDF was not signed.", &e),
        }
    }

    /// Ask how to sign: the certificate, the details, whether to show it, and with which ink.
    fn certificate_options(&self, first: bool) -> Option<(Identity, SignRequest, bool, Option<Arc<SignatureArt>>)> {
        let mtm = self.mtm();
        let saved = signature_store::load();
        let rect = |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let form = NSView::initWithFrame(mtm.alloc(), rect(0.0, 0.0, 360.0, 170.0));
        let row = |title: &str, y: f64| {
            let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
            label.setAlignment(NSTextAlignment::Right);
            label.setFrame(rect(0.0, y + 3.0, 84.0, 18.0));
            form.addSubview(&label);
        };
        let popup = |y: f64| {
            let p = NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(90.0, y - 1.0, 270.0, 26.0), false);
            form.addSubview(&p);
            p
        };
        let entry = |y: f64, hint: &str| {
            let f = NSTextField::initWithFrame(mtm.alloc(), rect(92.0, y, 266.0, 24.0));
            f.setPlaceholderString(Some(&NSString::from_str(hint)));
            form.addSubview(&f);
            f
        };
        row("Certificate", 140.0);
        let who = popup(140.0);
        row("Look", 106.0);
        let look = popup(106.0);
        // Titles may repeat, which menu items allow and `addItemWithTitle` does not.
        let add = |p: &NSPopUpButton, title: &str| {
            if let Some(menu) = p.menu() {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &NSString::from_str(title),
                        None,
                        &NSString::from_str(""),
                    )
                };
                menu.addItem(&item);
            }
        };
        for i in 0..saved.len() {
            add(&look, &if saved.len() == 1 { "My signature".to_string() } else { format!("My signature {}", i + 1) });
            if let Some(item) = look.lastItem() {
                item.setImage(Some(&menu_image(&saved[i], NSSize::new(80.0, 18.0))));
            }
        }
        add(&look, "Name and date only");
        add(&look, "Nothing on the page");
        row("Reason", 72.0);
        let reason = entry(72.0, "Optional, e.g. I approve this document");
        row("Location", 38.0);
        let location = entry(38.0, "Optional");
        let lock = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &NSString::from_str("Allow no changes after signing"),
                None,
                None,
                mtm,
            )
        };
        lock.setFrame(rect(90.0, 6.0, 270.0, 20.0));
        // Only the first signature in a file can ask for that.
        lock.setEnabled(first);
        form.addSubview(&lock);

        let mut selected: Option<String> = None;
        loop {
            let mut known: Vec<Identity> = IMPORTED.with_borrow(Clone::clone);
            known.extend(oxie_sign::keychain_identities());
            known.retain(|i| i.expires.is_none_or(|e| e > now()));
            who.removeAllItems();
            for i in &known {
                add(&who, &i.name);
            }
            add(&who, "Create a Certificate…");
            add(&who, "Open a Certificate File…");
            let index = selected.take().and_then(|n| known.iter().position(|i| i.name == n)).unwrap_or(0);
            who.selectItemAtIndex(index as isize);

            let alert = NSAlert::new(mtm);
            alert.setMessageText(&NSString::from_str("Sign with a certificate"));
            alert.setInformativeText(&NSString::from_str(
                "Shows who signed, and whether the PDF was changed afterwards.",
            ));
            alert.setAccessoryView(Some(&form));
            alert.addButtonWithTitle(&NSString::from_str("Continue"));
            alert.addButtonWithTitle(&NSString::from_str("Cancel"));
            alert.window().setInitialFirstResponder(Some(&reason));
            // Tab goes from the reason to the place and back.
            unsafe {
                reason.setNextKeyView(Some(&location));
                location.setNextKeyView(Some(&reason));
            }
            if alert.runModal() != NSAlertFirstButtonReturn {
                return None;
            }
            let choice = who.indexOfSelectedItem().max(0) as usize;
            let Some(identity) = known.get(choice).cloned() else {
                let made = if choice == known.len() { self.create_certificate() } else { self.open_certificate() };
                selected = made;
                continue;
            };
            let shown = look.indexOfSelectedItem().max(0) as usize;
            let request = SignRequest {
                name: identity.name.clone(),
                reason: reason.stringValue().to_string(),
                location: location.stringValue().to_string(),
                signed_at: now(),
                lock: first && lock.state() == NSControlStateValueOn,
                appearance: None,
            };
            return Some((identity, request, shown <= saved.len(), saved.get(shown).cloned()));
        }
    }

    /// Ask one question. `None` if cancelled or left empty.
    fn prompt(&self, title: &str, text: &str, ok: &str, field: &NSTextField) -> Option<String> {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(text));
        alert.setAccessoryView(Some(field));
        alert.addButtonWithTitle(&NSString::from_str(ok));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        alert.window().setInitialFirstResponder(Some(field));
        let answered = alert.runModal() == NSAlertFirstButtonReturn;
        answered.then(|| field.stringValue().to_string())
    }

    fn create_certificate(&self) -> Option<String> {
        let mtm = self.mtm();
        let field =
            NSTextField::initWithFrame(mtm.alloc(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(280.0, 24.0)));
        field.setStringValue(&NSFullUserName());
        let name = self.prompt(
            "Create your own certificate",
            "It is kept in your Keychain and is valid for 5 years. It proves that a PDF was not changed. Other people’s apps will say your identity is not confirmed, because no authority vouches for it.",
            "Create",
            &field,
        )?;
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        match oxie_sign::create_identity(name, now()) {
            Ok(made) => Some(made.name),
            Err(e) => {
                self.warn("The certificate could not be created.", &e.to_string());
                None
            }
        }
    }

    fn open_certificate(&self) -> Option<String> {
        let mtm = self.mtm();
        let panel = NSOpenPanel::openPanel(mtm);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&["p12", "pfx"].map(NSString::from_str))));
        if panel.runModal() != NSModalResponseOK {
            return None;
        }
        let path = PathBuf::from(panel.URL()?.path()?.to_string());
        let field = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(280.0, 24.0)),
        );
        let password = self.prompt(
            "Password for this certificate",
            "Oxie uses the certificate until you quit and does not keep the password.",
            "Open",
            &field,
        )?;
        let opened = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|f| oxie_sign::import_identity(&f, &password).map_err(|e| e.to_string()));
        match opened {
            Ok(identity) => {
                let name = identity.name.clone();
                IMPORTED.with_borrow_mut(|all| all.insert(0, identity));
                Some(name)
            }
            Err(e) => {
                self.warn("The certificate could not be opened.", &e);
                None
            }
        }
    }
}

fn write_signed(destination: &Path, file: &[u8]) -> std::io::Result<()> {
    signature_store::write_private(destination, file)?;
    // An ordinary document, not a secret.
    std::fs::set_permissions(destination, std::os::unix::fs::PermissionsExt::from_mode(0o644))
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn date_text(unix: i64, with_time: bool) -> String {
    let formatter = NSDateFormatter::new();
    formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
    formatter.setTimeStyle(if with_time { NSDateFormatterStyle::ShortStyle } else { NSDateFormatterStyle::NoStyle });
    formatter.stringFromDate(&NSDate::dateWithTimeIntervalSince1970(unix as f64)).to_string()
}

/// The visible part of a certificate signature: the ink on the left, the details on the right.
fn certificate_look(
    art: Option<&SignatureArt>,
    ink: [u8; 3],
    name: &str,
    reason: &str,
    at: i64,
) -> (Vec<InkLayer>, (f32, f32)) {
    const HEIGHT: f32 = 46.0;
    const TEXT_WIDTH: f32 = 170.0;
    let mut layers = Vec::new();
    let mut left = 0.0;
    if let Some(art) = art {
        let area = art.fit(oxie_core::PageRect::new(0.0, 0.0, 110.0, HEIGHT));
        let area = oxie_core::PageRect::new(0.0, area.y, area.width, area.height);
        layers.push(InkLayer { color: ink, segs: art.placed(area) });
        left = area.width + 8.0;
    }
    let mut lines = vec![
        ("Digitally signed by".to_string(), "Helvetica", 6.5, [90, 90, 96]),
        (name.to_string(), "Helvetica-Bold", 10.5, [20, 20, 24]),
        (date_text(at, true), "Helvetica", 6.5, [90, 90, 96]),
    ];
    if !reason.trim().is_empty() {
        lines.push((reason.trim().to_string(), "Helvetica", 6.5, [90, 90, 96]));
    }
    let tall: f32 = lines.iter().map(|l| l.2 * 1.3).sum();
    let mut y = (HEIGHT - tall) * 0.5;
    let mut right = left;
    for (text, font, size, color) in lines {
        let (segs, width) = text_outline(&text, font, size);
        let k = (TEXT_WIDTH / width.max(1.0)).min(1.0);
        y += size * 1.3;
        let base = y - size * 0.3;
        layers.push(InkLayer { color, segs: segs.iter().map(|s| s.map(|x, v| (left + x * k, base + v * k))).collect() });
        right = right.max(left + width * k);
    }
    (layers, (right, HEIGHT))
}

/// The result of the check in plain words.
fn describe(reports: &[SignatureReport]) -> (String, String) {
    let who = |r: &SignatureReport| if r.signer.is_empty() { "an unnamed signer".to_string() } else { r.signer.clone() };
    let title = match reports {
        [] => return ("This PDF has no certificate signatures.".to_string(), String::new()),
        all if all.iter().any(|r| r.integrity == Integrity::Changed) => "A signature in this PDF is broken.",
        all if all.iter().any(|r| r.integrity == Integrity::Unknown) => "Not every signature could be checked.",
        [_] => "The signature is intact.",
        _ => "All signatures are intact.",
    };
    let parts: Vec<String> = reports
        .iter()
        .map(|r| {
            let mut text = format!("Signed by {}", who(r));
            if let Some(at) = r.signed_at {
                text.push_str(&format!(" on {}", date_text(at, true)));
            }
            text.push_str(match r.integrity {
                Integrity::Intact => ".\nThe PDF has not been changed since.",
                Integrity::AddedTo => {
                    ".\nWhat was signed is intact, but something was added to the PDF later, such as another signature."
                }
                Integrity::Changed => ".\nThe PDF was changed after signing, so this signature no longer counts.",
                Integrity::Unknown => ".\nOxie can’t check this kind of signature.",
            });
            if matches!(r.integrity, Integrity::Intact | Integrity::AddedTo) {
                text.push_str(if r.trusted {
                    "\nmacOS trusts the certificate."
                } else {
                    "\nThe signer’s identity is not confirmed by an authority that macOS trusts."
                });
            }
            if !r.reason.is_empty() {
                text.push_str(&format!("\nReason: {}", r.reason));
            }
            if !r.location.is_empty() {
                text.push_str(&format!("\nLocation: {}", r.location));
            }
            text
        })
        .collect();
    (title.to_string(), parts.join("\n\n"))
}

/// A few words for the window's subtitle.
pub fn short_status(reports: &[SignatureReport]) -> Option<String> {
    let last = reports.last()?;
    Some(if reports.iter().any(|r| r.integrity == Integrity::Changed) {
        "Broken signature".to_string()
    } else if reports.iter().any(|r| r.integrity == Integrity::Unknown) {
        "Signature not checked".to_string()
    } else if reports.len() == 1 {
        format!("Signed by {}", last.signer)
    } else {
        format!("{} signatures", reports.len())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_signature_is_never_described_as_fine() {
        let report = |integrity| SignatureReport {
            signer: "Ann".to_string(),
            integrity,
            trusted: true,
            signed_at: Some(0),
            reason: String::new(),
            location: String::new(),
            locks: false,
        };
        let mixed = [report(Integrity::Changed), report(Integrity::Intact)];
        assert!(describe(&mixed).0.contains("broken"));
        assert_eq!(short_status(&mixed).as_deref(), Some("Broken signature"));
        let unknown = [report(Integrity::Unknown)];
        assert!(!describe(&unknown).1.contains("trusts") && !describe(&unknown).0.contains("intact"));
        assert_eq!(short_status(&[report(Integrity::Intact)]).as_deref(), Some("Signed by Ann"));
        assert_eq!(short_status(&[]), None);
    }
}
