//! Cuántos pares de `commons` quitaría la comprobación de lengua, con
//! ejemplos: `commonslang MODELO.alid PARES.jsonl`.
use auralis_crawl::{commons, langid::Model};
use std::io::{BufRead, BufReader};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = Model::load(&mut BufReader::new(std::fs::File::open(&a[1]).unwrap())).unwrap();
    let (mut n, mut bad) = (
        0u64,
        std::collections::BTreeMap::<String, (u64, u64)>::new(),
    );
    let mut shown = 0;
    for l in BufReader::new(std::fs::File::open(&a[2]).unwrap()).lines() {
        let Ok(l) = l else { break };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&l) else {
            continue;
        };
        let (lang, t) = (
            v["lang"].as_str().unwrap_or(""),
            v["caption"].as_str().unwrap_or(""),
        );
        n += 1;
        let e = bad.entry(lang.to_string()).or_default();
        e.0 += 1;
        if commons::wrong_lang(&m, lang, t) {
            e.1 += 1;
            if shown < 40 {
                shown += 1;
                println!("{lang} → {:?}: {t:.120}", m.guess(t).map(|g| g.lang));
            }
        }
    }
    println!("{n} pares");
    for (l, (t, b)) in bad {
        println!("{l}: quita {b} de {t}");
    }
}
