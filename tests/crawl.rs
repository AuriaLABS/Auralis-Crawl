//! Rastreo de un sitio servido en local: robots.txt, sitemap, TDMRep,
//! `X-Robots-Tag: noai`, enlaces fuera del sitio, una página en otra lengua y
//! reanudación. Lo que queda en WARC lo tiene que poder leer `batch`.

use auralis_crawl::batch;
use auralis_crawl::crawl::{self, Config, ExploreOpts, LangFilter, Site};
use auralis_crawl::langid::Trainer;
use auralis_crawl::pipeline;
use std::io::{BufRead, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ES: &str =
    "La biblioteca municipal abrió ayer sus puertas después de varios meses de obras. \
Los vecinos del barrio pudieron recorrer las nuevas salas de lectura, el archivo histórico y el \
espacio dedicado a los más pequeños, donde se organizarán talleres todas las semanas. La directora \
explicó que el edificio conserva la fachada original y que la reforma ha mejorado la luz natural \
de todas las plantas, algo que los lectores llevaban años pidiendo.";

const EN: &str = "The town library reopened yesterday after several months of building work. \
Neighbours were able to walk through the new reading rooms, the historical archive and the space \
for young children, where workshops will be held every week. The director explained that the \
building keeps its original facade and that the works have improved the natural light on every \
floor, something readers had been asking for years.";

/// Texto del PDF de prueba: en ASCII, porque la fuente estándar del PDF
/// mínimo no lleva tildes.
const PDF_ES: &[&str] = &[
    "El archivo historico de la ciudad guarda las actas del concejo desde el siglo",
    "dieciseis y los vecinos pueden consultarlas en la sala de lectura todos los dias",
    "laborables. La coleccion incluye tambien cartas, planos de calles y registros de",
    "obras publicas que ayudan a entender como crecio el barrio antiguo durante los",
    "ultimos cuatro siglos. Los investigadores que quieran estudiar estos fondos deben",
    "pedir cita con una semana de antelacion y presentar un breve resumen de su trabajo.",
];

/// Un PDF mínimo escrito a mano: una página con una línea de texto.
fn tiny_pdf(lines: &[&str]) -> String {
    let body: String = lines.iter().map(|l| format!("({l}) Tj T* ")).collect();
    let content = format!("BT /F1 10 Tf 14 TL 20 720 Td {body}ET");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 2000 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objs.len() + 1
    ));
    for off in offsets {
        out.push_str(&format!("{off:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objs.len() + 1
    ));
    out
}

fn page(title: &str, text: &str, links: &[&str]) -> String {
    let a: String = links
        .iter()
        .map(|l| format!("<li><a href=\"{l}\">{l}</a></li>"))
        .collect();
    format!(
        "<!doctype html><html><head><title>{title}</title></head><body>\
         <nav><ul>{a}</ul></nav><main><h1>{title}</h1><p>{text}</p></main></body></html>"
    )
}

/// Sirve el sitio en 127.0.0.1. Devuelve la base y el registro de rutas
/// pedidas.
fn serve() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let l2 = log.clone();
    let b2 = base.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            if r.read_line(&mut first).is_err() {
                continue;
            }
            let mut ua = String::new();
            loop {
                let mut l = String::new();
                if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                    break;
                }
                if l.to_ascii_lowercase().starts_with("user-agent:") {
                    ua = l[11..].trim().to_string();
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
            assert!(ua.starts_with("AuralisCrawl/"), "user-agent: {ua}");
            l2.lock().unwrap().push(path.clone());
            let html = "text/html; charset=utf-8";
            let (status, ctype, extra, body): (&str, &str, String, String) = match path.as_str() {
                // RFC 9309: el robots.txt se sigue aunque redirija.
                "/robots.txt" => (
                    "301 Moved Permanently",
                    "text/plain",
                    format!("Location: {b2}/robots-real.txt\r\n"),
                    String::new(),
                ),
                "/robots-real.txt" => (
                    "200 OK",
                    "text/plain",
                    String::new(),
                    format!("User-agent: *\nDisallow: /privado/\nSitemap: {b2}/sitemap.xml\n"),
                ),
                "/.well-known/tdmrep.json" => (
                    "200 OK",
                    "application/json",
                    String::new(),
                    r#"[{"location":"/reservado/*","tdm-reservation":1}]"#.into(),
                ),
                "/sitemap.xml" => (
                    "200 OK",
                    "application/xml",
                    String::new(),
                    format!("<urlset><url><loc>{b2}/solo-sitemap</loc></url></urlset>"),
                ),
                "/" => (
                    "200 OK",
                    html,
                    String::new(),
                    page(
                        "Portada",
                        ES,
                        &[
                            "/a",
                            "/privado/x",
                            "/reservado/y",
                            "/noai",
                            "/en",
                            "/doc.pdf",
                            "/viejo",
                            "https://otro.example/z",
                            "https://otro.example/w",
                        ],
                    ),
                ),
                "/a" => ("200 OK", html, String::new(), page("A", ES, &["/b", "/"])),
                "/b" => ("200 OK", html, String::new(), page("B", ES, &[])),
                "/doc.pdf" => ("200 OK", "application/pdf", String::new(), tiny_pdf(PDF_ES)),
                "/solo-sitemap" => ("200 OK", html, String::new(), page("S", ES, &[])),
                "/viejo" => (
                    "301 Moved Permanently",
                    html,
                    format!("Location: {b2}/b\r\n"),
                    String::new(),
                ),
                "/noai" => (
                    "200 OK",
                    html,
                    "X-Robots-Tag: noai\r\n".into(),
                    page("N", ES, &[]),
                ),
                // Otra lengua: ni se guarda ni se sigue /en-hijo.
                "/en" => ("200 OK", html, String::new(), page("E", EN, &["/en-hijo"])),
                _ => ("404 Not Found", "text/plain", String::new(), "no".into()),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    (base, log)
}

fn lang_filter() -> LangFilter {
    let mut t = Trainer::new(1 << 16);
    for _ in 0..20 {
        t.add("es", ES);
        t.add("en", EN);
    }
    LangFilter {
        model: Arc::new(t.finish()),
        langs: vec!["es".into()],
        min_margin: 0.0,
        min_fit: f64::NEG_INFINITY,
        min_chars: 100,
    }
}

fn stored_paths(out: &std::path::Path) -> Vec<String> {
    let mut v = Vec::new();
    for f in crawl::warc_files(out).unwrap() {
        for r in auralis_crawl::warc::open(&f).unwrap() {
            let r = r.unwrap();
            if r.warc_type() == Some("response") {
                let u = url::Url::parse(r.target_uri().unwrap()).unwrap();
                v.push(u.path().to_string());
            }
        }
    }
    v.sort();
    v
}

#[test]
fn crawls_a_site_with_all_rules() {
    let (base, log) = serve();
    let out = std::env::temp_dir().join(format!("ac-crawl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let host = url::Url::parse(&base)
        .unwrap()
        .host_str()
        .unwrap()
        .to_string();
    let site = Site {
        host,
        seeds: vec![format!("{base}/")],
        hosts: vec![],
        max_pages: 100,
        reason: "prueba".into(),
        owner: String::new(),
        sitemaps: true,
        langs: vec![],
    };
    let cfg = Config {
        contact: "pruebas@example.org".into(),
        min_delay: Duration::from_millis(1),
        max_page_bytes: 1 << 20,
        max_pdf_bytes: 1 << 20,
        timeout: Duration::from_secs(5),
        lang_filter: Some(lang_filter()),
    };
    let opts = ExploreOpts {
        max_sites: 10,
        jobs: 2,
        ..ExploreOpts::default()
    };
    let s = crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    assert_eq!(s.sites_done, 1);
    assert_eq!(stored_paths(&out), ["/", "/a", "/b", "/solo-sitemap"]);
    // Del PDF, solo su texto, en un registro `conversion`.
    let mut conv = Vec::new();
    for f in crawl::warc_files(&out).unwrap() {
        for r in auralis_crawl::warc::open(&f).unwrap() {
            let r = r.unwrap();
            if r.warc_type() == Some("conversion") {
                conv.push((
                    r.target_uri().unwrap().to_string(),
                    String::from_utf8(r.body.clone()).unwrap(),
                ));
            }
        }
    }
    assert_eq!(conv.len(), 1, "{conv:?}");
    assert!(conv[0].0.ends_with("/doc.pdf"));
    assert!(conv[0].1.contains("actas del concejo"), "{:?}", conv[0].1);

    let asked = log.lock().unwrap().clone();
    for never in ["/privado/x", "/en-hijo", "/z", "/w"] {
        assert!(
            !asked.iter().any(|p| p == never),
            "pidió {never}: {asked:?}"
        );
    }
    // Lo reservado por TDMRep ni se pide.
    assert!(!asked.iter().any(|p| p == "/reservado/y"), "{asked:?}");

    let informe = std::fs::read_to_string(out.join("informe.jsonl")).unwrap();
    assert_eq!(informe.lines().count(), 1);
    assert!(informe.contains("\"ai_opt_out\":1"), "{informe}");
    assert!(informe.contains("\"other_lang\":1"), "{informe}");
    assert!(informe.contains("\"unreachable_hosts\":[]"), "{informe}");
    let fin =
        std::fs::read_to_string(out.join(format!("{}.fin", crawl::host_stem(&site.host)))).unwrap();
    assert_eq!(fin, "ok 5 pdf");

    // Relanzar no vuelve a pedir nada: el sitio está terminado.
    let before = log.lock().unwrap().len();
    let s = crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    assert_eq!(s.sites_done, 1);
    assert_eq!(log.lock().unwrap().len(), before);

    // batch lee los WARC como los de Common Crawl.
    let work = out.join("batch");
    let inputs: Vec<PathBuf> = crawl::warc_files(&out).unwrap();
    let pcfg = pipeline::Config {
        min_chars: 100,
        ..pipeline::Config::default()
    };
    let r = batch::run(&inputs, &work, 1, &pcfg, None, |_| {}).unwrap();
    let kept: u64 = r.processed.iter().map(|f| f.kept).sum();
    assert!(kept >= 1, "batch no guardó nada");
    let mut jsonl = String::new();
    for e in std::fs::read_dir(&work).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "jsonl") {
            std::fs::File::open(&p)
                .unwrap()
                .read_to_string(&mut jsonl)
                .unwrap();
        }
    }
    assert!(jsonl.contains("biblioteca municipal"));
    assert!(
        jsonl.contains("actas del concejo"),
        "el texto del PDF pasa por batch"
    );
    std::fs::remove_dir_all(&out).unwrap();
}

/// Un rastreo cortado antes de guardar la cola (cierre de la ventana) se
/// reanuda con los enlaces de las páginas ya guardadas, sin volver a pedirlas.
#[test]
fn resumes_without_queue_file() {
    let (base, log) = serve();
    let out = std::env::temp_dir().join(format!("ac-crawl-resume-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let host = url::Url::parse(&base)
        .unwrap()
        .host_str()
        .unwrap()
        .to_string();
    let mut site = Site {
        host,
        seeds: vec![format!("{base}/")],
        hosts: vec![],
        max_pages: 1,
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
        max_sites: 10,
        jobs: 1,
        ..ExploreOpts::default()
    };
    crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    assert_eq!(stored_paths(&out), ["/"]);
    // Como si el proceso se hubiera cortado: sin .fin ni .queue.
    let stem = crawl::host_stem(&site.host);
    std::fs::remove_file(out.join(format!("{stem}.fin"))).unwrap();
    std::fs::remove_file(out.join(format!("{stem}.queue"))).unwrap();
    let before = log.lock().unwrap().len();
    site.max_pages = 100;
    crawl::explore(std::slice::from_ref(&site), &cfg, &out, &opts, &|_| {}).unwrap();
    let paths = stored_paths(&out);
    assert!(
        paths.contains(&"/a".to_string()) && paths.contains(&"/b".to_string()),
        "{paths:?}"
    );
    // La portada no se vuelve a pedir.
    let asked: Vec<String> = log.lock().unwrap()[before..].to_vec();
    assert!(!asked.iter().any(|p| p == "/"), "{asked:?}");
    let fin = std::fs::read_to_string(out.join(format!("{stem}.fin"))).unwrap();
    assert!(
        fin.starts_with("ok ") && fin != "ok 0" && fin != "ok 1",
        "{fin}"
    );
    std::fs::remove_dir_all(&out).unwrap();
}

#[test]
fn discovery_filters() {
    assert!(crawl::denied("es.wikipedia.org"));
    assert!(crawl::denied("www.facebook.com"));
    assert!(crawl::denied("127.0.0.1"));
    assert!(crawl::denied("localhost"));
    assert!(!crawl::denied("www.cervantesvirtual.com"));
    assert!(!crawl::denied("notx.com"));
    assert!(crawl::denied("otro.example"));
    assert!(crawl::denied("admin.20minutos.es"));
    assert!(!crawl::denied("www.mail-archive.com"));
    assert_eq!(crawl::base_domain("blog.ejemplo.es"), "ejemplo.es");
    assert_eq!(crawl::base_domain("www.sede.gob.es"), "sede.gob.es");
    assert_eq!(crawl::base_domain("noticias.uol.com.br"), "uol.com.br");
    assert_eq!(crawl::base_domain("ejemplo.es"), "ejemplo.es");
}

#[test]
fn default_site_list_is_valid() {
    let sites = crawl::parse_sites(crawl::DEFAULT_SITES).unwrap();
    assert!(sites.len() >= 40);
    for s in &sites {
        assert!(
            !crawl::denied(&s.host),
            "{} está en la lista de bloqueo",
            s.host
        );
        assert!(s.seeds[0].starts_with("https://"));
    }
}
