//! Times how long a page's tiles take to draw: `cargo run --release --example tile_bench -- file.pdf`
use std::path::Path;
use std::time::Instant;

use oxie_core::{PageIndex, PageRect, PageRotation, PdfEngine, PixelSize, TileRenderRequest};
use oxie_pdfium::PdfiumEngine;

fn main() {
    let path = std::env::args().nth(1).expect("path to a PDF");
    let session = PdfiumEngine::load_default()
        .expect("load pdfium")
        .open_file(Path::new(&path), None)
        .expect("open pdf");
    let mut buf = vec![0_u8; 512 * 512 * 4];
    for scale in [2.0_f32, 8.0] {
        let start = Instant::now();
        let mut tiles = 0;
        for page in 0..session.page_count().min(4) {
            for tile in 0..12_u32 {
                let (col, row) = (tile % 3, tile / 3);
                let origin = ((col * 512) as f32, (row * 512) as f32);
                let req = TileRenderRequest {
                    page: PageIndex::new(page),
                    scale_px_per_pt: scale,
                    page_clip_pt: PageRect::new(0.0, 0.0, 1.0, 1.0),
                    pixel_size: PixelSize::new(512, 512),
                    tile_origin_px: origin,
                    rotation: PageRotation::Deg0,
                };
                session.render_tile(&req, &mut buf, &|| false).expect("render");
                tiles += 1;
            }
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        println!("scale {scale}: {tiles} tiles, {ms:.0} ms, {:.2} ms each", ms / f64::from(tiles));
    }
}
