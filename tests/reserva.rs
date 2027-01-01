//! Un sitio que reserva la minería de textos y datos en su aviso legal (art.
//! 67.3 TRLPI): el aviso se pide pronto, el sitio se deja al verlo, queda en
//! `reservas.tsv` y no se vuelve a rastrear.

use auralis_crawl::crawl::{self, Config, ExploreOpts, Site};
use std::io::{BufRead, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: &str = "<p>La biblioteca municipal abrió ayer sus puertas después de varios meses de obras, con nuevas salas de lectura y un archivo histórico.</p>";

fn serve() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let l2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            if r.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                    break;
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            l2.lock().unwrap().push(path.clone());
            let (status, ctype, body) = match path.as_str() {
                "/robots.txt" => ("200 OK", "text/plain", "User-agent: *\nAllow: /\n".to_string()),
                "/" => (
                    "200 OK",
                    "text/html; charset=utf-8",
                    format!(
                        "<html><body>{PAGE}<a href=\"/a\">a</a> <a href=\"/b\">b</a> <a href=\"/c\">c</a> <footer><a href=\"/aviso-legal\">Aviso legal</a></footer></body></html>"
                    ),
                ),
                "/a" | "/b" | "/c" => (
                    "200 OK",
                    "text/html; charset=utf-8",
                    format!("<html><body>{PAGE}</body></html>"),
                ),
                "/aviso-legal" => (
                    "200 OK",
                    "text/html; charset=utf-8",
                    format!("<html><body>{PAGE}<p>De conformidad con el artículo 67.3 del Real Decreto-ley 24/2021, la reproducción de los contenidos de este portal mediante minería de textos y datos queda expresamente reservada.</p></body></html>"),
                ),
                _ => ("404 Not Found", "text/plain", "no".to_string()),
            };
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, log)
}

#[test]
fn leaves_site_with_written_reservation() {
    let (base, log) = serve();
    let out = std::env::temp_dir().join(format!("auralis-reserva-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let host = url::Url::parse(&base)
        .unwrap()
        .host_str()
        .unwrap()
        .to_string();
    let site = Site {
        host: host.clone(),
        seeds: vec![format!("{base}/")],
        hosts: vec![],
        max_pages: 100,
        reason: "prueba".into(),
        owner: String::new(),
        sitemaps: false,
        langs: vec![],
    };
    let cfg = Config {
        contact: "pruebas@example.org".into(),
        min_delay: Duration::from_millis(1),
        max_page_bytes: 1 << 20,
        max_pdf_bytes: 1 << 20,
        timeout: Duration::from_secs(5),
        lang_filter: None,
    };
    let opts = ExploreOpts {
        max_sites: 1,
        jobs: 1,
        ..ExploreOpts::default()
    };
    crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    let asked = log.lock().unwrap().clone();
    let pages: Vec<&String> = asked
        .iter()
        .filter(|p| !p.contains(".txt") && !p.contains("well-known"))
        .collect();
    assert_eq!(
        pages,
        ["/", "/aviso-legal"],
        "el aviso legal primero y nada después: {asked:?}"
    );
    let fin =
        std::fs::read_to_string(out.join(format!("{}.fin", crawl::host_stem(&host)))).unwrap();
    assert_eq!(fin, "reserva-tdm");
    let res = std::fs::read_to_string(out.join("reservas.tsv")).unwrap();
    assert!(
        res.starts_with(&format!("{host}\tart. 67.3 TRLPI\t{base}/aviso-legal\t")),
        "{res}"
    );

    // Al relanzar no se vuelve a pedir nada del sitio.
    let before = log.lock().unwrap().len();
    crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    assert_eq!(log.lock().unwrap().len(), before);
    let _ = std::fs::remove_dir_all(&out);
}
