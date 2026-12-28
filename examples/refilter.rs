//! Vuelve a pasar las reglas de relleno y avisos sobre un JSONL ya hecho.
//! Uso: cargo run --release --example refilter -- docs.jsonl...

use auralis_crawl::quality;
use std::io::BufRead;

fn main() {
    let (mut docs, mut placeholder, mut with_notice, mut lines) = (0u64, 0u64, 0u64, 0u64);
    let mut examples: Vec<(String, String)> = Vec::new();
    for path in std::env::args().skip(1) {
        let f = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
        for line in f.lines() {
            let v: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
            let text = v["text"].as_str().unwrap_or_default();
            let url = v["url"].as_str().unwrap_or_default().to_string();
            docs += 1;
            if quality::is_placeholder(text) {
                placeholder += 1;
                if examples.len() < 6 {
                    examples.push((url.clone(), text.chars().take(120).collect()));
                }
            }
            let (_, n) = quality::strip_notices(text);
            if n > 0 {
                with_notice += 1;
                lines += n as u64;
            }
        }
    }
    println!("documentos: {docs}");
    println!("relleno (se descartan): {placeholder}");
    println!("con líneas de aviso: {with_notice} ({lines} líneas quitadas)");
    for (u, t) in examples {
        println!("  {u}\n    {}", t.replace('\n', " | "));
    }
}
