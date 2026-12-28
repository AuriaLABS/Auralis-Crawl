//! Lectura remota contra un servidor HTTP local que falla a propósito: 503,
//! conexión cortada a mitad, servidor que ignora `Range` y 404.

use auralis_crawl::batch;
use auralis_crawl::pipeline::Config;
use auralis_crawl::remote::{Fetcher, ResumableReader};
use flate2::write::GzEncoder;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Petición 1: 503. Petición 2: 200 y corta al 40 %. Después, 206 con Range.
    Flaky,
    /// Corta al 40 % y luego responde 200 completo aunque se pida Range.
    IgnoresRange,
    /// Siempre 404.
    NotFound,
}

/// Sirve `body` en `127.0.0.1:puerto/x.warc.gz`. Devuelve la URL y el
/// contador de peticiones.
fn serve(body: Vec<u8>, mode: Mode) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x.warc.gz", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut req = Vec::new();
            let mut b = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") {
                if s.read(&mut b).unwrap_or(0) == 0 {
                    break;
                }
                req.push(b[0]);
            }
            let req = String::from_utf8_lossy(&req).to_ascii_lowercase();
            let n = c.fetch_add(1, Ordering::SeqCst);
            let from: usize = req
                .lines()
                .find_map(|l| l.strip_prefix("range: bytes="))
                .and_then(|r| r.trim_end_matches('-').trim().parse().ok())
                .unwrap_or(0);
            let cut = body.len() * 2 / 5;
            let _ = match (mode, n) {
                (Mode::NotFound, _) => {
                    s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                }
                (Mode::Flaky, 0) => s.write_all(
                    b"HTTP/1.1 503 Slow Down\r\nRetry-After: 0\r\nContent-Length: 0\r\n\r\n",
                ),
                (Mode::Flaky, 1) | (Mode::IgnoresRange, 0) => {
                    let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    s.write_all(h.as_bytes())
                        .and_then(|_| s.write_all(&body[..cut]))
                }
                (Mode::Flaky, _) if from > 0 => {
                    let rest = &body[from..];
                    let h = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n\
                         Content-Range: bytes {}-{}/{}\r\n\r\n",
                        rest.len(),
                        from,
                        body.len() - 1,
                        body.len()
                    );
                    s.write_all(h.as_bytes()).and_then(|_| s.write_all(rest))
                }
                _ => {
                    let h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    s.write_all(h.as_bytes()).and_then(|_| s.write_all(&body))
                }
            };
            // Cerrar: así el corte al 40 % es un corte de verdad.
        }
    });
    (url, count)
}

fn warc_gz(pages: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..pages {
        // Palabras inventadas con sílabas, distintas en cada página.
        const SIL: &[&str] = &[
            "ma", "lo", "ter", "su", "bri", "can", "do", "fe", "ni", "por",
        ];
        let word = |k: usize| {
            format!(
                "{}{}{}",
                SIL[k % 10],
                SIL[(k / 10) % 10],
                SIL[(k / 100) % 10]
            )
        };
        let text: String = (0..80)
            .map(|j| {
                format!(
                    "La {} de la {} y el {}.",
                    word(i * 131 + j * 17),
                    word(j * 7 + i),
                    word(i + j)
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let html = format!("<html><body><article><p>{text}</p></article></body></html>");
        let http = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n{html}");
        let raw = format!(
            "WARC/1.0\r\nWARC-Type: response\r\nWARC-Target-URI: https://e.es/{i}\r\n\
             WARC-Date: 2026-01-01T00:00:00Z\r\nContent-Length: {}\r\n\r\n{http}\r\n\r\n",
            http.len()
        );
        let mut e = GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(raw.as_bytes()).unwrap();
        out.extend(e.finish().unwrap());
    }
    out
}

fn fast() -> Arc<Fetcher> {
    let mut f = Fetcher::new(Duration::from_millis(5));
    f.retries = 4;
    Arc::new(f)
}

#[test]
fn reader_survives_503_and_a_cut_connection() {
    let body = warc_gz(30);
    let (url, count) = serve(body.clone(), Mode::Flaky);
    let mut r = ResumableReader::new(fast(), &url);
    let mut got = Vec::new();
    r.read_to_end(&mut got).unwrap();
    assert_eq!(got, body);
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(r.stats.reconnects, 2);
}

#[test]
fn reader_skips_ahead_when_range_is_ignored() {
    let body = warc_gz(30);
    let (url, _) = serve(body.clone(), Mode::IgnoresRange);
    let mut got = Vec::new();
    ResumableReader::new(fast(), &url)
        .read_to_end(&mut got)
        .unwrap();
    assert_eq!(got, body);
}

#[test]
fn not_found_is_final() {
    let (url, count) = serve(Vec::new(), Mode::NotFound);
    let err = ResumableReader::new(fast(), &url)
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert!(err.to_string().contains("404"), "{err}");
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn batch_from_url_matches_local_file() {
    let body = warc_gz(40);
    let root = std::env::temp_dir().join(format!("ac-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let local = root.join("x.warc.gz");
    std::fs::write(&local, &body).unwrap();
    let (url, _) = serve(body, Mode::Flaky);
    let cfg = Config::default();

    let wl = root.join("local");
    let wr = root.join("remoto");
    batch::run(&[local], &wl, 1, &cfg, None, |_| {}).unwrap();
    let rep = batch::run_with(&[PathBuf::from(&url)], &wr, 1, &cfg, None, fast(), |_| {}).unwrap();
    assert!(rep.failed.is_empty(), "{:?}", rep.failed);
    assert_eq!(rep.processed[0].kept, 40);

    // Mismos documentos y firmas; solo cambia el campo warc_file.
    let read = |d: &std::path::Path| std::fs::read_to_string(d.join("x.jsonl")).unwrap();
    let local_docs = read(&wl).replace(&root.join("x.warc.gz").display().to_string(), "X");
    let remote_docs = read(&wr).replace(&url, "X");
    assert_eq!(local_docs, remote_docs);
    assert_eq!(
        std::fs::read(wl.join("x.sig")).unwrap(),
        std::fs::read(wr.join("x.sig")).unwrap()
    );
    std::fs::remove_dir_all(&root).unwrap();
}
