//! Comprueba que compactar el HTML no cambia lo que se extrae: para cada
//! respuesta HTML de los WARC dados, compara texto, título, lengua, metas
//! robots y TDM, y el contenido principal, con y sin compactar.
//!
//! cargo run --release --example compactcheck -- WARC...

use auralis_crawl::compact::compact_html;
use auralis_crawl::content::{self, Params};
use auralis_crawl::extract::html_blocks;
use auralis_crawl::http::Response;
use auralis_crawl::warc;

fn main() {
    let (mut n, mut diff, mut before, mut after) = (0u64, 0u64, 0usize, 0usize);
    let (mut gz_before, mut gz_after) = (0usize, 0usize);
    for f in std::env::args().skip(1) {
        for r in warc::open(std::path::Path::new(&f)).unwrap() {
            let r = r.unwrap();
            if r.warc_type() != Some("response") {
                continue;
            }
            let Some(resp) = Response::parse(&r.body) else {
                continue;
            };
            let a = String::from_utf8_lossy(resp.body).into_owned();
            let cb = compact_html(resp.body);
            let b = String::from_utf8_lossy(&cb).into_owned();
            n += 1;
            before += resp.body.len();
            after += cb.len();
            let gz = |b: &[u8], l| {
                use std::io::Write;
                let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(l));
                e.write_all(b).unwrap();
                e.finish().unwrap().len()
            };
            gz_before += gz(resp.body, 6);
            gz_after += gz(&cb, 9);
            let (pa, ba) = html_blocks(&a);
            let (pb, bb) = html_blocks(&b);
            let ma = content::select(&ba, &Params::default()).text;
            let mb = content::select(&bb, &Params::default()).text;
            let same = pa.text == pb.text
                && pa.title == pb.title
                && pa.lang == pb.lang
                && pa.robots_meta == pb.robots_meta
                && pa.tdm_reserved == pb.tdm_reserved
                && ma == mb;
            if !same {
                diff += 1;
                if diff <= 5 {
                    eprintln!("DIFERENTE: {}", r.target_uri().unwrap_or(""));
                    let x = pa
                        .text
                        .chars()
                        .zip(pb.text.chars())
                        .position(|(x, y)| x != y);
                    if let Some(p) = x {
                        let s: String = pa
                            .text
                            .chars()
                            .skip(p.saturating_sub(40))
                            .take(120)
                            .collect();
                        let t: String = pb
                            .text
                            .chars()
                            .skip(p.saturating_sub(40))
                            .take(120)
                            .collect();
                        eprintln!("  antes:  {s:?}\n  después: {t:?}");
                    } else {
                        eprintln!(
                            "  texto igual; título/lengua/meta/principal distintos: {} vs {}",
                            ma.len(),
                            mb.len()
                        );
                    }
                }
            }
        }
    }
    println!(
        "gzip: {:.1} KB/página antes, {:.1} KB/página compactado",
        gz_before as f64 / n.max(1) as f64 / 1e3,
        gz_after as f64 / n.max(1) as f64 / 1e3
    );
    println!(
        "{n} páginas, {diff} distintas; HTML {:.1} -> {:.1} KB/página",
        before as f64 / n.max(1) as f64 / 1e3,
        after as f64 / n.max(1) as f64 / 1e3
    );
}
