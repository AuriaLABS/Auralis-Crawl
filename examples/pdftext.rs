//! Texto limpio de PDF locales, para revisar la extracción:
//! cargo run --release --example pdftext -- FICHERO.pdf...
use std::time::Instant;

fn main() {
    for f in std::env::args().skip(1) {
        let bytes = std::fs::read(&f).unwrap();
        let t0 = Instant::now();
        let text = auralis_crawl::pdf::text(&bytes);
        let ms = t0.elapsed().as_millis();
        match text {
            Some(t) => {
                let head: String = t.chars().take(300).collect();
                println!(
                    "== {f}: {} KB -> {} caracteres en {ms} ms\n{head}\n",
                    bytes.len() / 1024,
                    t.chars().count()
                );
            }
            None => println!("== {f}: {} KB -> sin texto ({ms} ms)\n", bytes.len() / 1024),
        }
    }
}
