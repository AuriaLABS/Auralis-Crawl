//! Caracteres por lengua en shards de Auralis (documentos separados por una
//! línea vacía): cargo run --release --example shardlangs -- MODELO.alid SHARD...
use std::collections::BTreeMap;
fn main() {
    let mut args = std::env::args().skip(1);
    let model =
        auralis_crawl::langid::Model::load(&mut std::fs::File::open(args.next().unwrap()).unwrap())
            .unwrap();
    let mut chars: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for f in args {
        let text = std::fs::read_to_string(&f).unwrap();
        for doc in text.split("\n\n").filter(|d| !d.trim().is_empty()) {
            let sample: String = doc.chars().take(2000).collect();
            let l = model
                .guess(&sample)
                .map(|g| g.lang)
                .unwrap_or_else(|| "?".into());
            let e = chars.entry(l).or_default();
            e.0 += 1;
            e.1 += doc.chars().count() as u64;
        }
    }
    let total: u64 = chars.values().map(|v| v.1).sum();
    let mut v: Vec<_> = chars.into_iter().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1 .1));
    for (l, (d, c)) in v {
        println!("{l}\t{d}\t{c}\t{:.1}%", c as f64 * 100.0 / total as f64);
    }
}
