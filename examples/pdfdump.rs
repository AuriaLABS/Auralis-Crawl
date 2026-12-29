//! Imprime el texto limpio de un PDF: cargo run --example pdfdump -- F.pdf
fn main() {
    let f = std::env::args().nth(1).unwrap();
    print!(
        "{}",
        auralis_crawl::pdf::text(&std::fs::read(f).unwrap()).unwrap_or_default()
    );
}
