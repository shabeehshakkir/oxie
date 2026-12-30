//! `cargo run --release -p oxie-pdfium --example shrink -- in.pdf out-prefix [password]`

use oxie_pdfium::{Progress, Quality, compress_pdf};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).unwrap();
    println!("{}: {} KB", args[1], bytes.len() / 1024);
    for q in Quality::ALL {
        let start = std::time::Instant::now();
        let out = compress_pdf(&bytes, args.get(3).map(String::as_str), q, &Progress::default());
        let took = start.elapsed();
        match out {
            Ok(Some(b)) => {
                println!("  {q:?}: {} KB in {took:?}", b.len() / 1024);
                std::fs::write(format!("{}-{q:?}.pdf", args[2]), b).unwrap();
            }
            other => println!("  {q:?}: {:?} in {took:?}", other.map(|o| o.map(|b| b.len()))),
        }
    }
}
