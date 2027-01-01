//! Qué párrafos de unos shards ve como reserva de TDM: `tdmscan SHARD...`.
use std::collections::BTreeMap;
fn main() {
    let mut seen: BTreeMap<(String, String), u64> = BTreeMap::new();
    for f in std::env::args().skip(1) {
        let t = std::fs::read_to_string(&f).unwrap_or_default();
        for para in t.split('\n') {
            if let Some(r) = auralis_crawl::tdmtext::reservation(para) {
                let k: String = para.chars().take(200).collect();
                *seen.entry((r.to_string(), k)).or_default() += 1;
            }
        }
    }
    for ((r, p), n) in &seen {
        println!("{n}\t{r}\t{p}");
    }
}
