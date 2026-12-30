//! Aplica pdf::rejoin al texto de un JSONL de batch (líneas antes y después).
use std::io::BufRead;
fn main() {
    let f = std::env::args().nth(1).unwrap();
    let (mut a, mut b, mut n) = (0, 0, 0);
    let mut sample = String::new();
    for l in std::io::BufReader::new(std::fs::File::open(f).unwrap()).lines() {
        let v: serde_json::Value = serde_json::from_str(&l.unwrap()).unwrap();
        if !v["url"].as_str().unwrap_or("").ends_with(".pdf") {
            continue;
        }
        let t = v["text"].as_str().unwrap();
        let r = auralis_crawl::pdf::rejoin(t);
        a += t.lines().count();
        b += r.lines().count();
        n += 1;
        if n == 3 {
            sample = r.chars().take(900).collect();
        }
    }
    println!("{n} PDF: {a} líneas -> {b}\n{sample}");
}
