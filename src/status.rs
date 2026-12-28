//! `estado.txt`: resumen de un directorio de rastreo, en texto, para mirar
//! cómo va sin parar nada (se abre con cualquier editor). `crawl` lo
//! reescribe cada minuto; `auralis-crawl estado DIR` lo imprime.
//!
//! Lo saca de los ficheros del rastreo: `HOST.visited` (páginas guardadas),
//! `HOST.fin` (sitios terminados), `*.warc.gz` (tamaño), `sitios.tsv`
//! (sitios conocidos) e `informe.jsonl` (lenguas y por qué un sitio no dio
//! nada).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Páginas guardadas en total (líneas `+ ` de los `.visited`).
pub fn count_pages(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "visited") {
            if let Ok(f) = fs::File::open(&p) {
                n += BufReader::new(f)
                    .lines()
                    .map_while(Result::ok)
                    .filter(|l| l.starts_with("+ "))
                    .count() as u64;
            }
        }
    }
    n
}

#[derive(Debug, Default)]
pub struct Summary {
    pub pages: u64,
    pub warc_bytes: u64,
    pub warc_files: u64,
    pub sites_known: u64,
    pub sites_done: u64,
    pub sites_with_pages: u64,
    pub by_lang: BTreeMap<String, u64>,
    pub zero_reasons: BTreeMap<String, u64>,
    pub top_sites: Vec<(u64, String)>,
}

/// Por qué un sitio terminado no guardó nada, en pocas palabras.
fn zero_reason(r: &serde_json::Value) -> String {
    let n = |k: &str| r.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
    let status = r.get("http_status").and_then(|v| v.as_object());
    let has = |code: &str| status.is_some_and(|m| m.contains_key(code));
    if r.get("unreachable_hosts")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty())
    {
        "sin acceso (robots.txt o conexión)".into()
    } else if has("403") || has("401") {
        "bloquea el rastreador (403)".into()
    } else if n("tdm_reserved") + n("ai_opt_out") > 0 {
        "reserva TDM o noai".into()
    } else if n("robots_disallowed") > 0 && n("requests") <= n("robots_disallowed") + 3 {
        "robots.txt no deja".into()
    } else if n("other_lang") > 0 {
        "otra lengua".into()
    } else if n("too_short") > 0 {
        "poco texto (¿JavaScript?)".into()
    } else {
        "otros".into()
    }
}

pub fn summarize(dir: &Path) -> io::Result<Summary> {
    let mut s = Summary::default();
    let mut per_site: HashMap<String, u64> = HashMap::new();
    for e in fs::read_dir(dir)?.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if let Some(host) = name.strip_suffix(".visited") {
            let n = fs::File::open(&p)
                .map(|f| {
                    BufReader::new(f)
                        .lines()
                        .map_while(Result::ok)
                        .filter(|l| l.starts_with("+ "))
                        .count() as u64
                })
                .unwrap_or(0);
            s.pages += n;
            if n > 0 {
                per_site.insert(host.to_string(), n);
            }
        } else if name.ends_with(".fin") {
            s.sites_done += 1;
        } else if name.ends_with(".warc.gz") {
            s.warc_files += 1;
            s.warc_bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    s.sites_with_pages = per_site.len() as u64;
    s.sites_known = fs::read_to_string(dir.join("sitios.tsv"))
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count() as u64)
        .unwrap_or(0);
    // Del informe vale la última línea de cada sitio.
    let mut last: HashMap<String, serde_json::Value> = HashMap::new();
    if let Ok(f) = fs::File::open(dir.join("informe.jsonl")) {
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                if let Some(h) = v.get("host").and_then(|h| h.as_str()) {
                    last.insert(h.to_string(), v);
                }
            }
        }
    }
    for (host, r) in &last {
        if let Some(m) = r.get("by_lang").and_then(|v| v.as_object()) {
            for (l, n) in m {
                *s.by_lang.entry(l.clone()).or_default() += n.as_u64().unwrap_or(0);
            }
        }
        if !per_site.contains_key(host) {
            *s.zero_reasons.entry(zero_reason(r)).or_default() += 1;
        }
    }
    let mut top: Vec<(u64, String)> = per_site.into_iter().map(|(h, n)| (n, h)).collect();
    top.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    top.truncate(25);
    s.top_sites = top;
    Ok(s)
}

fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else {
        format!("{:.0} MB", b / 1e6)
    }
}

/// El texto de `estado.txt`. `run` es (tiempo de esta tanda, páginas al
/// empezarla, sitios en marcha, sitios en cola), si hay un rastreo en marcha.
pub fn render(s: &Summary, run: Option<(Duration, u64, usize, usize)>) -> String {
    let mut t = String::new();
    let now = crate::warcwriter::iso8601(std::time::SystemTime::now());
    t.push_str(&format!("Estado del rastreo ({now}, hora UTC)\n\n"));
    t.push_str(&format!("Páginas guardadas: {}\n", s.pages));
    t.push_str(&format!(
        "WARC: {} en {} ficheros ({} por página)\n",
        human(s.warc_bytes),
        s.warc_files,
        if s.pages > 0 {
            format!("{:.1} KB", s.warc_bytes as f64 / s.pages as f64 / 1e3)
        } else {
            "-".into()
        }
    ));
    t.push_str(&format!(
        "Sitios: {} conocidos, {} terminados, {} con páginas\n",
        s.sites_known, s.sites_done, s.sites_with_pages
    ));
    if let Some((elapsed, at_start, active, queued)) = run {
        let new = s.pages.saturating_sub(at_start);
        let h = elapsed.as_secs_f64() / 3600.0;
        t.push_str(&format!(
            "Esta tanda: {} páginas en {:.0} min ({:.0} por hora); {} sitios en marcha y {} en cola\n",
            new,
            elapsed.as_secs_f64() / 60.0,
            if h > 0.0 { new as f64 / h } else { 0.0 },
            active,
            queued
        ));
    }
    if !s.by_lang.is_empty() {
        t.push_str("\nLenguas (sitios terminados):\n");
        let mut v: Vec<_> = s.by_lang.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        for (l, n) in v {
            t.push_str(&format!("  {l}: {n}\n"));
        }
    }
    if !s.zero_reasons.is_empty() {
        t.push_str("\nSitios terminados sin ninguna página, por qué:\n");
        let mut v: Vec<_> = s.zero_reasons.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        for (r, n) in v {
            t.push_str(&format!("  {n:>5}  {r}\n"));
        }
    }
    if !s.top_sites.is_empty() {
        t.push_str("\nSitios con más páginas:\n");
        for (n, h) in &s.top_sites {
            t.push_str(&format!("  {n:>6}  {h}\n"));
        }
    }
    t
}

/// Reescribe `estado.txt` de forma atómica.
pub fn write(
    dir: &Path,
    started: Instant,
    pages_at_start: u64,
    active: usize,
    queued: usize,
) -> io::Result<()> {
    let s = summarize(dir)?;
    let text = render(
        &s,
        Some((started.elapsed(), pages_at_start, active, queued)),
    );
    let tmp = dir.join("estado.txt.tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        // Saltos de línea de Windows, para el Bloc de notas antiguo.
        f.write_all(text.replace('\n', "\r\n").as_bytes())?;
    }
    fs::rename(tmp, dir.join("estado.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_of_a_crawl_dir() {
        let d = std::env::temp_dir().join(format!("ac-estado-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("a.es.visited"),
            "+ https://a.es/\n+ https://a.es/b\n- https://a.es/c\n",
        )
        .unwrap();
        fs::write(d.join("b.es.visited"), "- https://b.es/\n").unwrap();
        fs::write(d.join("a.es.fin"), "ok 2").unwrap();
        fs::write(d.join("b.es.fin"), "vacío").unwrap();
        fs::write(d.join("a.es-00000.warc.gz"), vec![0u8; 3000]).unwrap();
        fs::write(
            d.join("sitios.tsv"),
            "a.es\t1\t\tx\nb.es\t1\t\tx\nc.es\t1\t\tx\n",
        )
        .unwrap();
        fs::write(
            d.join("informe.jsonl"),
            "{\"host\":\"a.es\",\"by_lang\":{\"es\":2}}\n{\"host\":\"b.es\",\"by_lang\":{},\"http_status\":{\"403\":1}}\n",
        )
        .unwrap();
        let s = summarize(&d).unwrap();
        assert_eq!(
            (s.pages, s.sites_done, s.sites_known, s.sites_with_pages),
            (2, 2, 3, 1)
        );
        assert_eq!(s.warc_bytes, 3000);
        assert_eq!(s.by_lang.get("es"), Some(&2));
        assert_eq!(s.zero_reasons.get("bloquea el rastreador (403)"), Some(&1));
        let text = render(&s, Some((Duration::from_secs(1800), 0, 3, 7)));
        assert!(text.contains("Páginas guardadas: 2"), "{text}");
        assert!(
            text.contains("4 por hora") || text.contains("por hora"),
            "{text}"
        );
        write(&d, Instant::now(), 0, 0, 0).unwrap();
        assert!(fs::read_to_string(d.join("estado.txt"))
            .unwrap()
            .contains("\r\n"));
        fs::remove_dir_all(&d).unwrap();
    }
}
