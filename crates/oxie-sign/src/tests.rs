use lopdf::{Document, Object, dictionary};
use oxie_core::{InkLayer, PageIndex, PageRect, PathSeg};

use super::*;
use crate::identity::temporary_identity;

const NOW: i64 = 1_790_000_000;

/// Two pages, the second turned sideways, with an empty signature field on the first.
fn blank_pdf(with_field: bool, modern: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let field = doc.new_object_id();
    let mut kids = Vec::new();
    for turned in [0, 90] {
        let mut page = dictionary! {
            "Type" => "Page", "Parent" => pages, "Rotate" => turned,
            "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
        };
        if with_field && turned == 0 {
            page.set("Annots", vec![Object::Reference(field)]);
        }
        kids.push(Object::Reference(doc.add_object(page)));
    }
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages };
    if with_field {
        doc.set_object(field, dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig", "T" => Object::string_literal("Approval"),
            "Rect" => vec![100.into(), 100.into(), 300.into(), 150.into()], "P" => kids[0].clone(),
        });
        let form = doc.add_object(dictionary! { "Fields" => vec![Object::Reference(field)] });
        catalog.set("AcroForm", form);
    }
    doc.set_object(pages, dictionary! { "Type" => "Pages", "Count" => 2, "Kids" => kids });
    let root = doc.add_object(catalog);
    doc.trailer.set("Root", root);
    let mut out = Vec::new();
    if modern { doc.save_modern(&mut out).unwrap() } else { doc.save_to(&mut out).unwrap() }
    out
}

fn request(page: u32) -> SignRequest {
    let square = vec![PathSeg::Move(310.0, 60.0), PathSeg::Line(350.0, 60.0), PathSeg::Line(350.0, 90.0), PathSeg::Close];
    SignRequest {
        name: "Zoë Tester".to_string(),
        reason: "I agree (fully)".to_string(),
        signed_at: NOW,
        appearance: Some(Appearance {
            page: PageIndex::new(page),
            rect: PageRect::new(300.0, 50.0, 120.0, 50.0),
            layers: vec![InkLayer { color: [0, 0, 160], segs: square }],
        }),
        ..Default::default()
    }
}

#[test]
fn signing_only_appends_and_shows_any_later_change() {
    let me = temporary_identity("Zoë Tester", NOW);
    for modern in [false, true] {
        let plain = blank_pdf(false, modern);
        assert!(!has_signatures(&plain) && check(&plain).unwrap().is_empty());
        let signed = sign(&plain, &request(1), &me).unwrap();
        assert!(signed.starts_with(&plain), "the original bytes are untouched");

        let report = check(&signed).unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].integrity, Integrity::Intact, "modern: {modern}");
        assert_eq!((report[0].signer.as_str(), report[0].reason.as_str()), ("Zoë Tester", "I agree (fully)"));
        assert!(!report[0].trusted, "nobody vouches for a certificate you made yourself");

        // One changed byte anywhere is noticed.
        for at in [plain.len() / 2, signed.len() - 40] {
            let mut forged = signed.clone();
            forged[at] ^= 1;
            let seen = check(&forged);
            assert!(!matches!(&seen, Ok(r) if r.iter().any(|r| r.integrity == Integrity::Intact)), "byte {at}");
        }
        let mut longer = signed.clone();
        longer.extend_from_slice(b"\n9 0 obj\n<<>>\nendobj\n");
        assert_eq!(check(&longer).unwrap()[0].integrity, Integrity::AddedTo);
    }
}

#[test]
fn a_second_signature_keeps_the_first_one_valid() {
    let (a, b) = (temporary_identity("First", NOW), temporary_identity("Second", NOW));
    let once = sign(&blank_pdf(false, false), &request(0), &a).unwrap();
    let twice = sign(&once, &SignRequest { appearance: None, ..request(0) }, &b).unwrap();
    let report = check(&twice).unwrap();
    let seen: Vec<_> = report.iter().map(|r| (r.signer.as_str(), r.integrity)).collect();
    assert_eq!(seen, [("First", Integrity::AddedTo), ("Second", Integrity::Intact)]);
}

#[test]
fn a_locked_document_takes_no_more_signatures() {
    let me = temporary_identity("Me", NOW);
    let locked = sign(&blank_pdf(false, false), &SignRequest { lock: true, ..request(0) }, &me).unwrap();
    assert!(check(&locked).unwrap()[0].locks);
    assert!(matches!(sign(&locked, &request(0), &me), Err(SignError::Locked)));
}

#[test]
fn the_documents_own_signature_field_is_used() {
    let me = temporary_identity("Me", NOW);
    let file = blank_pdf(true, false);
    let (page, rect) = empty_signature_field(&file).unwrap();
    assert_eq!((page, rect), (PageIndex::new(0), PageRect::new(100.0, 650.0, 200.0, 50.0)));
    let mut ask = request(0);
    ask.appearance.as_mut().unwrap().rect = PageRect::new(150.0, 655.0, 90.0, 40.0);
    let signed = sign(&file, &ask, &me).unwrap();
    assert!(empty_signature_field(&signed).is_none(), "it is no longer waiting");
    let doc = Document::load_mem(&signed).unwrap();
    let form = doc.get_dictionary(doc.catalog().unwrap().get(b"AcroForm").unwrap().as_reference().unwrap()).unwrap();
    assert_eq!(form.get(b"Fields").unwrap().as_array().unwrap().len(), 1, "no second field was added");
    assert_eq!(check(&signed).unwrap()[0].integrity, Integrity::Intact);
}

#[test]
fn files_that_are_no_pdf_are_refused() {
    let me = temporary_identity("Me", NOW);
    assert!(matches!(sign(b"hello", &request(0), &me), Err(SignError::Damaged)));
    assert!(import_identity(b"hello", "x").is_err());
}
