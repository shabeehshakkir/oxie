//! Print every detected form field on every page, one tab-separated line each.
//! Usage: `cargo run -p oxie-pdfium --example dump_form -- file.pdf`

use oxie_core::{FormFieldKind, PageIndex, PdfEngine};
use oxie_pdfium::PdfiumEngine;

fn main() {
    let path = std::env::args().nth(1).expect("usage: dump_form <file.pdf>");
    let engine = PdfiumEngine::load_default().expect("load pdfium");
    let session = engine
        .open_file(std::path::Path::new(&path), None)
        .expect("open pdf");
    for page in 0..session.metadata().page_count {
        let idx = PageIndex::new(page);
        let text = session.extract_page_text(idx).expect("page text");
        let layout = session
            .extract_page_form_layout(idx, Some(&text))
            .expect("form layout");
        for f in &layout.fields {
            let kind = match &f.kind {
                FormFieldKind::TextField { .. } => "Text".to_string(),
                FormFieldKind::CheckBox { checked } => format!("Check:{checked}"),
                FormFieldKind::RadioButton { checked } => format!("Radio:{checked}"),
                FormFieldKind::ComboBox { .. } => "Combo".to_string(),
                FormFieldKind::ListBox { .. } => "List".to_string(),
                FormFieldKind::TableCell { row, col, .. } => format!("Cell:{row}:{col}"),
                FormFieldKind::CombField { cell_rects, .. } => format!("Comb:{}", cell_rects.len()),
                FormFieldKind::BlankLine { .. } => "Line".to_string(),
            };
            println!(
                "{page}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{kind}\t{:.1}\t{}\t{:?}",
                f.rect.x,
                f.rect.y,
                f.rect.right(),
                f.rect.bottom(),
                f.font_size_pt,
                f.name,
                f.kind.current_text()
            );
        }
    }
}
