//! Form fields, buttons and links that Oxie writes into a PDF.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use oxie_core::{
    Control, ControlAction, ControlKind, DocumentCommand, EncryptOptions, FormFieldKind, FormFieldSource, LinkTarget,
    PageIndex, PageRect, PageRotation, PageSize, PdfDocumentSession, PdfEngine, PlacedControl, SaveMode,
};
use oxie_pdfium::{PdfiumEngine, encrypt_pdf_bytes};

const P0: PageIndex = PageIndex(0);
const P1: PageIndex = PageIndex(1);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("oxie-control-{}-{}.pdf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        Self(std::env::temp_dir().join(name))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn blank(engine: &PdfiumEngine, pages: u32) -> Temp {
    let file = Temp::new();
    let size = PageSize::new(400.0, 600.0);
    engine.create_file(&DocumentCommand::InsertBlankPages { at_index: 0, count: pages, size }, &file.0).unwrap();
    file
}

fn control(kind: ControlKind, rect: PageRect, name: &str) -> Control {
    Control { kind, rect, name: name.to_string(), required: false }
}

fn text() -> ControlKind {
    ControlKind::Text { multiline: false, comb: None }
}

fn put(session: &mut Box<dyn PdfDocumentSession>, page: PageIndex, controls: Vec<Control>) {
    session.apply_command(&DocumentCommand::PutControls { page, controls, framed: true }).unwrap();
}

fn controls(session: &dyn PdfDocumentSession, page: PageIndex) -> Vec<PlacedControl> {
    session.extract_page_form_layout(page, None).unwrap().controls
}

fn change(session: &mut Box<dyn PdfDocumentSession>, page: PageIndex, at: usize, edit: impl FnOnce(&mut Control)) {
    let placed = controls(&**session, page).swap_remove(at);
    let mut after = placed.control.clone();
    edit(&mut after);
    let annot_index = placed.annot_index;
    session.apply_command(&DocumentCommand::ChangeControl { page, annot_index, before: placed.control, after }).unwrap();
}

fn value(session: &dyn PdfDocumentSession, page: PageIndex, name: &str) -> String {
    let layout = session.extract_page_form_layout(page, None).unwrap();
    layout.fields.iter().find(|f| f.name == name).unwrap().kind.current_text().to_string()
}

fn dark(session: &dyn PdfDocumentSession, page: PageIndex, r: PageRect) -> usize {
    let mut buf = Vec::new();
    let size = session.render_overview(page, 800, PageRotation::Deg0, &mut buf).unwrap();
    let scale = size.width as f32 / session.page_sizes()[page.as_usize()].width_pt;
    let range = |from: f32, len: f32| ((from + 2.0) * scale) as usize..((from + len - 2.0) * scale) as usize;
    let is_dark = |x: usize, y: usize| buf[(y * size.width as usize + x) * 4..][..3].iter().all(|v| *v < 110);
    range(r.y, r.height).map(|y| range(r.x, r.width).filter(|x| is_dark(*x, y)).count()).sum()
}

#[test]
fn fields_are_made_filled_moved_and_removed() {
    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 1);
    let mut s = engine.open_file(&file.0, None).unwrap();
    let options = vec!["Red".to_string(), "Grün".to_string()];
    let name_box = PageRect::new(40.0, 40.0, 180.0, 22.0);
    put(
        &mut s,
        P0,
        vec![
            control(text(), name_box, "Full name"),
            control(text(), PageRect::new(40.0, 80.0, 180.0, 22.0), "Full name"),
            control(ControlKind::CheckBox, PageRect::new(40.0, 120.0, 14.0, 14.0), ""),
            control(ControlKind::Choice { options: options.clone() }, PageRect::new(40.0, 160.0, 180.0, 22.0), "Größe v1.0"),
        ],
    );
    let made = controls(&*s, P0);
    let names: Vec<_> = made.iter().map(|c| c.control.name.as_str()).collect();
    assert_eq!(names, ["Full name", "Full name 2", "Checkbox 1", "Größe v1 0"]);
    assert_eq!(made[3].control.kind, ControlKind::Choice { options });
    assert!(made[0].control.rect.is_close_to(name_box, 0.1), "{:?}", made[0].control.rect);

    // They can be filled in, and show it.
    assert_eq!(dark(&*s, P0, name_box), 0);
    s.apply_command(&DocumentCommand::SetFormTextValue { page: P0, annot_index: 0, value: "Ada Lovelace".into() }).unwrap();
    s.apply_command(&DocumentCommand::ToggleFormCheckbox { page: P0, annot_index: 2 }).unwrap();
    s.apply_command(&DocumentCommand::SelectFormOption { page: P0, annot_index: 3, option_index: 1 }).unwrap();
    assert_eq!(value(&*s, P0, "Full name"), "Ada Lovelace");
    assert_eq!(value(&*s, P0, "Größe v1 0"), "Grün");
    assert!(dark(&*s, P0, name_box) > 40);
    assert!(dark(&*s, P0, PageRect::new(40.0, 120.0, 14.0, 14.0)) > 10);

    // What was filled in stays when the field changes.
    let moved = PageRect::new(100.0, 300.0, 250.0, 30.0);
    change(&mut s, P0, 0, |c| {
        c.rect = moved;
        c.name = "Name".into();
        c.required = true;
    });
    change(&mut s, P0, 3, |c| c.rect.width = 120.0);
    assert_eq!(value(&*s, P0, "Name"), "Ada Lovelace");
    assert_eq!(value(&*s, P0, "Größe v1 0"), "Grün");
    assert!(dark(&*s, P0, moved) > 40);
    assert_eq!(dark(&*s, P0, name_box), 0);
    assert!(controls(&*s, P0)[0].control.required);
    assert!(!controls(&*s, P0)[1].control.required);

    let out = Temp::new();
    s.save_pdf(&SaveMode::WorkingCopy { path: out.0.clone() }).unwrap();
    let again = engine.open_file(&out.0, None).unwrap();
    assert_eq!(value(&*again, P0, "Name"), "Ada Lovelace");
    let layout = again.extract_page_form_layout(P0, None).unwrap();
    assert!(layout.fields.iter().any(|f| f.kind == FormFieldKind::CheckBox { checked: true }));

    s.apply_command(&DocumentCommand::ClearForm).unwrap();
    assert_eq!(value(&*s, P0, "Name"), "");
    assert_eq!(dark(&*s, P0, moved), 0);
    let layout = s.extract_page_form_layout(P0, None).unwrap();
    assert!(layout.fields.iter().all(|f| !f.kind.is_checked()));

    s.apply_command(&DocumentCommand::RemoveControl { page: P0, annot_index: 1 }).unwrap();
    let names: Vec<_> = controls(&*s, P0).into_iter().map(|c| c.control.name).collect();
    assert_eq!(names, ["Name", "Checkbox 1", "Größe v1 0"]);
    s.undo().unwrap();
    assert_eq!(controls(&*s, P0).len(), 4);
}

#[test]
fn buttons_and_links_lead_somewhere() {
    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 2);
    let mut s = engine.open_file(&file.0, None).unwrap();
    let button = |action| ControlKind::Button { title: "Next (page)".into(), color: [20, 90, 200], action };
    let at = PageRect::new(40.0, 40.0, 120.0, 30.0);
    put(
        &mut s,
        P0,
        vec![
            control(button(ControlAction::Page(P1)), at, ""),
            control(ControlKind::Link { action: ControlAction::Web("https://oxie.dev/é".into()) }, PageRect::new(40.0, 100.0, 100.0, 20.0), ""),
            control(ControlKind::Link { action: ControlAction::Page(P1) }, PageRect::new(40.0, 140.0, 100.0, 20.0), ""),
            control(button(ControlAction::Print), PageRect::new(40.0, 180.0, 120.0, 30.0), ""),
            control(button(ControlAction::ClearForm), PageRect::new(40.0, 220.0, 120.0, 30.0), ""),
        ],
    );
    let made = controls(&*s, P0);
    assert_eq!(made[0].control.kind, button(ControlAction::Page(P1)));
    assert_eq!(made[1].control.kind, ControlKind::Link { action: ControlAction::Web("https://oxie.dev/%C3%A9".into()) });
    assert_eq!(made[2].control.kind, ControlKind::Link { action: ControlAction::Page(P1) });
    assert_eq!(made[3].control.kind, button(ControlAction::Print));
    assert_eq!(made[4].control.kind, button(ControlAction::ClearForm));
    let links = s.extract_page_links(P0).unwrap();
    assert_eq!(links.len(), 2);
    assert!(matches!(&links[1].target, LinkTarget::InternalPage(P1, Some(top)) if top.y.abs() < 0.5), "{links:?}");

    change(&mut s, P0, 0, |c| {
        c.kind = ControlKind::Button { title: "Éire".into(), color: [250, 220, 40], action: ControlAction::Web("mailto:a@b.nl".into()) };
    });
    change(&mut s, P0, 2, |c| c.kind = ControlKind::Link { action: ControlAction::None });
    let made = controls(&*s, P0);
    let ControlKind::Button { title, color, action } = &made[0].control.kind else { panic!("{:?}", made[0]) };
    assert_eq!((title.as_str(), color, action), ("Éire", &[250, 220, 40], &ControlAction::Web("mailto:a@b.nl".into())));
    assert_eq!(made[2].control.kind, ControlKind::Link { action: ControlAction::None });
    // Dark letters on a light button.
    assert!(dark(&*s, P0, at) > 40);

    // Pages can still be moved: what leads to one keeps doing so.
    change(&mut s, P0, 0, |c| c.kind = button(ControlAction::Page(P1)));
    s.apply_command(&DocumentCommand::InsertBlankPage { at_index: 1, size: PageSize::new(400.0, 600.0) }).unwrap();
    assert_eq!(controls(&*s, P0)[0].control.kind, button(ControlAction::Page(PageIndex(2))));
}

#[test]
fn controls_stand_upright_on_a_turned_page() {
    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 2);
    let mut s = engine.open_file(&file.0, None).unwrap();
    let left = PageRect::new(60.0, 50.0, 200.0, 40.0);
    let button = ControlKind::Button { title: "iiiiiiii".into(), color: [250, 250, 250], action: ControlAction::None };
    for turns in [1, 2, 3] {
        s.apply_command(&DocumentCommand::RotatePage { page: P0, quarter_turns_cw: 1 }).unwrap();
        put(&mut s, P0, vec![control(text(), left, "Field"), control(button.clone(), PageRect { y: 150.0, ..left }, "")]);
        let made = controls(&*s, P0);
        assert!(made[0].control.rect.is_close_to(left, 0.1), "{turns}: {:?}", made[0]);
        s.apply_command(&DocumentCommand::SetFormTextValue { page: P0, annot_index: 0, value: "WWWW".into() }).unwrap();
        // The words begin at the left and are one line high.
        assert!(dark(&*s, P0, PageRect { width: 60.0, ..left }) > 30, "{turns}");
        assert_eq!(dark(&*s, P0, PageRect { x: 160.0, width: 100.0, ..left }), 0, "{turns}");
        let on_button = |x: f32, width: f32| dark(&*s, P0, PageRect::new(x, 150.0, width, 40.0));
        assert!(on_button(120.0, 80.0) > 30, "{turns}");
        assert_eq!(on_button(60.0, 50.0) + on_button(210.0, 50.0), 0, "{turns}");
        s.undo().unwrap();
        s.undo().unwrap();
    }
}

#[test]
fn a_locked_pdf_stays_locked() {
    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 1);
    let bytes = std::fs::read(&file.0).unwrap();
    let options = EncryptOptions {
        user_password: "open".into(),
        owner_password: "owner".into(),
        allow_print: true,
        allow_copy: true,
        allow_modify: true,
        allow_annotate: true,
    };
    let locked = Temp::new();
    std::fs::write(&locked.0, encrypt_pdf_bytes(&bytes, &options).unwrap()).unwrap();
    let mut s = engine.open_file(&locked.0, Some("open")).unwrap();
    put(&mut s, P0, vec![control(text(), PageRect::new(40.0, 40.0, 180.0, 22.0), "Secret")]);
    s.apply_command(&DocumentCommand::SetFormTextValue { page: P0, annot_index: 0, value: "kept".into() }).unwrap();
    let out = Temp::new();
    s.save_pdf(&SaveMode::SaveInPlace { path: out.0.clone() }).unwrap();
    assert!(engine.open_file(&out.0, None).is_err());
    let again = engine.open_file(&out.0, Some("open")).unwrap();
    assert_eq!(value(&*again, P0, "Secret"), "kept");
}

/// A group of round buttons, as other programs make them, written into the page itself.
#[test]
fn parts_of_a_group_can_be_moved_and_removed() {
    use lopdf::{Document, Object, dictionary};

    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 1);
    let mut doc = Document::load(&file.0).unwrap();
    let page = doc.get_pages()[&1];
    let group = doc.new_object_id();
    let choice = |x: i64| {
        dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "Parent" => group, "AS" => "Off",
            "Rect" => vec![x.into(), 500.into(), (x + 14).into(), 514.into()],
        }
    };
    let kids = [doc.add_object(choice(40)), doc.add_object(choice(80))];
    let kids: Vec<Object> = kids.map(Object::Reference).to_vec();
    let field = dictionary! { "FT" => "Btn", "Ff" => 1 << 15, "T" => Object::string_literal("Size"), "Kids" => kids.clone() };
    doc.objects.insert(group, field.into());
    let link = dictionary! { "Subtype" => "Link", "Rect" => vec![1.into(), 1.into(), 50.into(), 50.into()] };
    let annots = [vec![link.into()], kids].concat();
    doc.get_dictionary_mut(page).unwrap().set("Annots", annots);
    doc.catalog_mut().unwrap().set("AcroForm", dictionary! { "Fields" => vec![group.into()] });
    doc.save(&file.0).unwrap();

    let mut s = engine.open_file(&file.0, None).unwrap();
    let kinds: Vec<_> = controls(&*s, P0).into_iter().map(|c| c.control.kind).collect();
    assert_eq!(kinds, [ControlKind::Link { action: ControlAction::None }, ControlKind::Other, ControlKind::Other]);
    change(&mut s, P0, 2, |c| c.rect.x = 200.0);
    let made = controls(&*s, P0);
    assert_eq!((made[2].control.rect.x, made[2].control.name.as_str()), (200.0, "Size"));
    for left in [2, 1] {
        s.apply_command(&DocumentCommand::RemoveControl { page: P0, annot_index: 1 }).unwrap();
        assert_eq!(controls(&*s, P0).len(), left);
    }
    // The name is free again, as nothing of the group is left.
    put(&mut s, P0, vec![control(text(), PageRect::new(40.0, 40.0, 180.0, 22.0), "Size")]);
    assert_eq!(controls(&*s, P0)[1].control.name, "Size");
}

#[test]
fn blanks_become_fields_without_a_box_of_their_own() {
    let engine = PdfiumEngine::load_default().unwrap();
    let file = blank(&engine, 1);
    let mut s = engine.open_file(&file.0, None).unwrap();
    let comb = ControlKind::Text { multiline: false, comb: Some(4) };
    let at = PageRect::new(40.0, 40.0, 160.0, 24.0);
    s.apply_command(&DocumentCommand::PutControls { page: P0, controls: vec![control(comb, at, "Code")], framed: false }).unwrap();
    s.apply_command(&DocumentCommand::SetFormTextValue { page: P0, annot_index: 0, value: "MWMWMWM".into() }).unwrap();
    // One letter in each quarter, and no more than fit.
    assert_eq!(value(&*s, P0, "Code"), "MWMW");
    for i in 0..4 {
        assert!(dark(&*s, P0, PageRect::new(40.0 + i as f32 * 40.0, 40.0, 40.0, 24.0)) > 5, "{i}");
    }
    let field = s.extract_page_form_layout(P0, None).unwrap().fields.swap_remove(0);
    assert!(matches!(field.source, FormFieldSource::AcroWidget { annot_index: 0 }));
}
