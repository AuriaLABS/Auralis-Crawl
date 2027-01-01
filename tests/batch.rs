//! batch + dedup de extremo a extremo con WARC sintéticos: mismo resultado con
//! 1 y con varios hilos, reanudación y duplicados entre ficheros.

use auralis_crawl::batch;
use auralis_crawl::globaldedup;
use auralis_crawl::pipeline::Config;
use flate2::write::GzEncoder;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn record(uri: &str, html: &str) -> Vec<u8> {
    let http = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}");
    let raw = format!(
        "WARC/1.0\r\nWARC-Type: response\r\nWARC-Target-URI: {uri}\r\n\
         WARC-Date: 2026-01-01T00:00:00Z\r\nContent-Length: {}\r\n\r\n{http}\r\n\r\n",
        http.len()
    );
    let mut e = GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(raw.as_bytes()).unwrap();
    e.finish().unwrap()
}

/// Una página de prosa distinta por `n`: frases con palabras elegidas con
/// un generador fijo, así que dos `n` distintos no comparten casi shingles.
fn page(n: usize) -> String {
    const SUJ: &[&str] = &[
        "el alcalde",
        "la vecina",
        "el médico",
        "la jueza",
        "el maestro",
        "la ingeniera",
        "el panadero",
        "la periodista",
        "el conductor",
        "la científica",
        "el pescador",
        "la abogada",
    ];
    const VERB: &[&str] = &[
        "explicó",
        "recordó",
        "anunció",
        "defendió",
        "criticó",
        "propuso",
        "negó",
        "celebró",
        "lamentó",
        "aseguró",
        "pidió",
        "contó",
    ];
    const OBJ: &[&str] = &[
        "el nuevo horario de los autobuses",
        "la reforma del mercado",
        "las obras del puente",
        "el plan para los barrios del sur",
        "la subida de los precios",
        "el cierre de la fábrica",
        "la apertura de la biblioteca",
        "los cambios en el hospital",
        "la fiesta del pueblo",
        "el informe sobre el agua",
        "la limpieza del río",
        "el concurso de música",
    ];
    const CUANDO: &[&str] = &[
        "durante la mañana",
        "antes del pleno",
        "en una carta",
        "ante la prensa",
        "en la radio",
        "tras la reunión",
        "por la tarde",
        "en la plaza",
        "con mucha calma",
        "sin dar detalles",
        "frente al ayuntamiento",
        "en un mensaje",
    ];
    let mut x = n as u64 * 0x9E37_79B9 + 12345;
    let mut pick = |v: &[&'static str]| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        v[(x >> 33) as usize % v.len()]
    };
    let frases: Vec<String> = (0..12)
        .map(|_| {
            format!(
                "{} {} {} {} y {} {}.",
                pick(SUJ),
                pick(VERB),
                pick(OBJ),
                pick(CUANDO),
                pick(VERB),
                pick(OBJ)
            )
        })
        .collect();
    format!(
        "<html lang=\"es\"><body><article><p>{}</p></article></body></html>",
        frases.join(" ")
    )
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ac-it-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 3 WARC con 10 páginas cada uno; las páginas 0–4 del primero se repiten,
/// con otra URL, en el tercero.
fn make_warcs(dir: &Path) -> Vec<PathBuf> {
    (0..3)
        .map(|f| {
            let p = dir.join(format!("w{f}.warc.gz"));
            let mut out = Vec::new();
            for i in 0..10 {
                out.extend(record(&format!("https://e.es/{f}/{i}"), &page(f * 10 + i)));
            }
            if f == 2 {
                for i in 0..5 {
                    out.extend(record(&format!("https://espejo.es/{i}"), &page(i)));
                }
            }
            fs::write(&p, out).unwrap();
            p
        })
        .collect()
}

fn files(dir: &Path, ext: &str) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(&p).unwrap(),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn batch_is_deterministic_resumable_and_dedups_across_files() {
    let root = tmpdir("batch");
    let inputs = make_warcs(&root);
    let cfg = Config::default();

    let w1 = root.join("w1");
    let w3 = root.join("w3");
    let r1 = batch::run(&inputs, &w1, 1, &cfg, None, |_| {}).unwrap();
    let r3 = batch::run(&inputs, &w3, 3, &cfg, None, |_| {}).unwrap();
    assert_eq!(r1.processed.len(), 3);
    assert!(r1.failed.is_empty());
    assert_eq!(r1.processed.iter().map(|f| f.kept).sum::<u64>(), 35);
    for ext in ["jsonl", "sig"] {
        assert_eq!(
            files(&w1, ext),
            files(&w3, ext),
            "{ext} distinto con 1 y 3 hilos"
        );
    }
    let _ = r3;

    // Relanzar no repite nada.
    let again = batch::run(&inputs, &w1, 2, &cfg, None, |_| {}).unwrap();
    assert_eq!((again.done_before, again.processed.len()), (3, 0));

    // Los 5 duplicados del tercer fichero se quitan y se queda el original.
    let out = root.join("kept.jsonl");
    let rep = globaldedup::run(std::slice::from_ref(&w1), None, Some(&out)).unwrap();
    assert_eq!((rep.docs, rep.kept, rep.removed), (35, 30, 5));
    let kept = fs::read_to_string(&out).unwrap();
    assert!(!kept.contains("espejo.es"));

    // Con la lista de sitios con reserva de TDM, los suyos no se escriben.
    let first_host = kept
        .lines()
        .next()
        .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .and_then(|v| v["url"].as_str().map(String::from))
        .and_then(|u| url::Url::parse(&u).ok())
        .and_then(|u| u.host_str().map(String::from))
        .unwrap();
    let with_host = kept
        .lines()
        .filter(|l| l.contains(&format!("//{first_host}/")))
        .count() as u64;
    let excl: std::collections::HashSet<String> = [first_host.clone()].into_iter().collect();
    let rep_x = globaldedup::run_excluding(&[], std::slice::from_ref(&w1), None, Some(&out), &excl)
        .unwrap();
    assert!(with_host > 0);
    assert_eq!((rep_x.kept, rep_x.excluded), (30 - with_host, with_host));
    assert!(!fs::read_to_string(&out)
        .unwrap()
        .contains(&format!("//{first_host}/")));

    // Repartido entre dos "máquinas", los mismos textos.
    let (wa, wb) = (root.join("wa"), root.join("wb"));
    batch::run(
        &batch::worker_slice(&inputs, 0, 2),
        &wa,
        1,
        &cfg,
        None,
        |_| {},
    )
    .unwrap();
    batch::run(
        &batch::worker_slice(&inputs, 1, 2),
        &wb,
        1,
        &cfg,
        None,
        |_| {},
    )
    .unwrap();
    let rep2 = globaldedup::run(&[wa, wb], None, None).unwrap();
    assert_eq!((rep2.kept, rep2.removed), (30, 5));

    fs::remove_dir_all(&root).unwrap();
}

/// Una fuente nueva contra un corpus ya construido: lo que ya está en los
/// shards de texto de referencia se quita y la referencia no se escribe.
#[test]
fn dedup_against_text_shards_drops_what_the_corpus_has() {
    use auralis_crawl::{dedup, textsig};
    let root = tmpdir("against");
    let inputs = make_warcs(&root);
    let cfg = Config::default();
    let work = root.join("w");
    batch::run(&inputs[..1], &work, 1, &cfg, None, |_| {}).unwrap();

    // El corpus ya tiene 3 de las 10 páginas (con otros saltos de línea,
    // como si las hubiera extraído otra herramienta) y un documento propio.
    let jsonl = fs::read_to_string(work.join("w0.jsonl")).unwrap();
    let texts: Vec<String> = jsonl
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["text"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(texts.len(), 10);
    let corpus = root.join("corpus");
    fs::create_dir_all(&corpus).unwrap();
    let own =
        "Solo del corpus: la vecina celebró la fiesta del pueblo en la plaza con mucha calma.";
    let shard = format!(
        "{}\n\n{}\n\n{own}\n\n",
        texts[2].replace(". ", ".\n"),
        texts[5]
    );
    fs::write(corpus.join("0000.txt"), shard).unwrap();
    fs::write(corpus.join("0001.txt"), format!("{}\n\n", texts[7])).unwrap();
    let refs = root.join("ref");
    let shards: Vec<PathBuf> = ["0000.txt", "0001.txt"]
        .iter()
        .map(|n| corpus.join(n))
        .collect();
    let r = textsig::run(&shards, &refs, 2, &dedup::Params::default()).unwrap();
    assert_eq!((r.files, r.skipped, r.docs), (2, 0, 4));
    // Sin cambios, al relanzar no se recalcula nada.
    let again = textsig::run(&shards, &refs, 2, &dedup::Params::default()).unwrap();
    assert_eq!((again.files, again.skipped), (2, 2));

    let out = root.join("out");
    let rep = globaldedup::run_against(
        std::slice::from_ref(&refs),
        std::slice::from_ref(&work),
        Some((&out, 4)),
        None,
    )
    .unwrap();
    assert_eq!(
        (rep.reference_docs, rep.docs, rep.kept, rep.removed),
        (4, 10, 7, 3)
    );
    let written: String = (0..4)
        .map(|i| fs::read_to_string(out.join(format!("{i:04}.txt"))).unwrap())
        .collect();
    assert!(!written.contains("Solo del corpus"));
    for (i, t) in texts.iter().enumerate() {
        assert_eq!(
            written.contains(t.as_str()),
            ![2, 5, 7].contains(&i),
            "página {i}"
        );
    }
    fs::remove_dir_all(&root).unwrap();
}
