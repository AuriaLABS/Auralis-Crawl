//! Reservas de minería de textos y datos escritas en el propio texto de las
//! páginas (aviso legal, pie de página), no en una señal técnica.
//!
//! El artículo 67.3 del TRLPI (Real Decreto-ley 24/2021, que traspone el
//! artículo 4 de la Directiva (UE) 2019/790) deja a los titulares reservarse
//! la minería de textos y datos. Muchos sitios lo hacen con una frase en el
//! pie o en el aviso legal, sin `tdm-reservation` ni `noai`. AuralisCrawl lo
//! respeta igual: un sitio que lo escribe queda fuera entero.
//!
//! Para no confundir con textos que solo *hablan* de la ley o de la minería de
//! datos (artículos, tesis, noticias), cada regla pide a la vez la referencia
//! legal o la actividad, un verbo de reserva u oposición y, salvo cuando se
//! cita el artículo, que se refiera a los contenidos del propio sitio.

/// Fragmentos que casi nunca salen juntos por casualidad, en minúsculas.
const TDM: &[&str] = &[
    "minería de textos",
    "mineria de textos",
    "minería de datos",
    "mineraxe de textos",
    "minaría de textos",
    "mineria de text",
    "text and data mining",
    "text & data mining",
    "text- and data-mining",
    "data mining",
    "fouille de textes",
    "estrazione di testo",
    "mineração de textos",
    "mineração de dados",
    "web scraping",
    "scraping",
    "crawling",
    "inteligencia artificial",
    "intelixencia artificial",
    "intel·ligència artificial",
    "artificial intelligence",
    "ai training",
    "training of ai",
    "entrenamiento de",
    "adestramento de",
];

const RESERVE: &[&str] = &[
    "reserva expresa",
    "reserva expressa",
    "reserva de derechos",
    "reserva de dereitos",
    "reserva de drets",
    "se reserva",
    "reservándose",
    "realiza la reserva",
    "realiza una reserva",
    "realiza unha reserva",
    "oposición expresa",
    "se opone",
    "se opón",
    "queda prohibid",
    "queda expresamente prohibid",
    "quedan prohibid",
    "está prohibid",
    "prohíbe",
    "prohibe",
    "prohibida",
    "prohibido",
    "prohibid",
    "prohibida",
    "non autoriza",
    "no autoriza",
    "no se autoriza",
    "sin autorización",
    "sen autorización",
    "sense autorització",
    "queda reservad",
    "expressly reserve",
    "express reservation",
    "reserves the right",
    "reserve our rights",
    "reservation of our rights",
    "opt out",
    "opt-out",
    "opts out",
    "is prohibited",
    "are prohibited",
    "strictly prohibited",
    "not permitted",
    "not authori",
    "may not be used",
    "interdit",
    "vietat",
    "è vietat",
    "reservados",
    "reservada",
    "reservado",
    "reservades",
    "reservat",
    "reserved",
    "reservadas",
];

const SITE: &[&str] = &[
    "este sitio",
    "esta web",
    "esta página",
    "este portal",
    "nuestros contenidos",
    "sus contenidos",
    "los contenidos de",
    "este sitio web",
    "esta páxina",
    "este sitio",
    "os contidos",
    "seus contidos",
    "aquest web",
    "aquest lloc",
    "aquest portal",
    "els continguts",
    "this website",
    "this site",
    "our website",
    "our content",
    "our site",
    "the content of",
    "ce site",
    "questo sito",
    "este site",
    "nosso conteúdo",
    "sus obras",
    "as súas obras",
    "de sus trabajos",
];

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn any(s: &str, list: &[&str]) -> bool {
    list.iter().any(|p| s.contains(p))
}

/// Frases de `text` (cortes en `.`, `;`, `!`, `?` y saltos de línea).
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = text.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        let end = match c {
            b'\n' => true,
            b'.' | b';' | b'!' | b'?' => b.get(i + 1).map_or(true, |n| n.is_ascii_whitespace()),
            _ => false,
        };
        if end {
            out.push(&text[start..=i]);
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

const LAW: &[&str] = &[
    "real decreto",
    "decreto-ley",
    "decreto - ley",
    "decreto-lei",
    "decreto - lei",
    "decret llei",
    "propiedad intelectual",
    "propiedade intelectual",
    "propietat intel",
    "trlpi",
    "lpi",
    "24/2021",
];

/// ¿Cita el artículo 67.3 de la ley de propiedad intelectual? El número solo
/// (no dentro de otra cifra) y la ley nombrada justo después.
fn cites_67_3(p: &str) -> bool {
    for pat in ["67.3", "67,3"] {
        let mut from = 0;
        while let Some(i) = p[from..].find(pat) {
            let at = from + i;
            let before = p[..at].chars().next_back();
            let after = p[at + pat.len()..].chars().next();
            let clean = !before.is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',')
                && !after.is_some_and(|c| c.is_ascii_digit());
            let tail: String = p[at..].chars().take(90).collect();
            if clean && any(&tail, LAW) {
                return true;
            }
            from = at + pat.len();
        }
    }
    false
}

/// Qué regla encuentra una reserva en `text`, si alguna. Se mira cada frase
/// con la siguiente (como mucho 700 caracteres), para que las piezas estén
/// juntas y no sueltas por un documento largo.
pub fn reservation(text: &str) -> Option<&'static str> {
    find(text).map(|(r, _)| r)
}

/// Como [`reservation`], con el trozo de texto donde está.
pub fn find(text: &str) -> Option<(&'static str, String)> {
    let ss = sentences(text);
    for i in 0..ss.len() {
        let mut w = ss[i].to_string();
        if let Some(n) = ss.get(i + 1) {
            if w.len() + n.len() <= 700 {
                w.push_str(n);
            }
        }
        if w.len() < 40 || w.len() > 1400 {
            continue;
        }
        let p = w.to_lowercase();
        if !any(&p, RESERVE) {
            continue;
        }
        // 1. El artículo 67.3 de la ley española.
        // Sin referirse al propio sitio puede ser una noticia sobre la ley:
        // entonces cuenta como la débil.
        let own = any(&p, SITE);
        if cites_67_3(&p) {
            let rule = if own { "art. 67.3 TRLPI" } else { WEAK };
            return Some((rule, w.trim().to_string()));
        }
        // 2. El artículo 4 de la Directiva 2019/790, con la reserva al lado.
        if p.contains("2019/790")
            && (p.contains("4(3)")
                || p.contains("artículo 4")
                || p.contains("article 4")
                || p.contains("artigo 4")
                || p.contains("art. 4"))
            && any(&p, &["reserv", "opt out", "opt-out", "oposición"])
        {
            let rule = if own || p.contains("our rights") || p.contains("this clause") {
                "art. 4 Directiva 2019/790"
            } else {
                WEAK
            };
            return Some((rule, w.trim().to_string()));
        }
        // 3. La actividad y los contenidos del propio sitio (más débil: ver
        // [`is_strong`]).
        if any(&p, TDM) && own {
            return Some((WEAK, w.trim().to_string()));
        }
    }
    None
}

/// La regla débil: hay que verla en el aviso legal o repetida en el sitio.
pub const WEAK: &str = "reserva en el texto";

/// ¿Basta con verla una vez? Las que citan la ley, sí; la débil solo en una
/// página de aviso legal o condiciones.
pub fn is_strong(rule: &str, url: &str) -> bool {
    rule != WEAK || legal_url(url)
}

/// ¿Parece la URL un aviso legal, condiciones de uso o derechos?
pub fn legal_url(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    [
        "aviso-legal",
        "avisolegal",
        "aviso_legal",
        "nota-legal",
        "legal",
        "terminos",
        "términos",
        "condiciones",
        "condicions",
        "condicions",
        "terms",
        "copyright",
        "derechos",
        "dereitos",
        "drets",
        "licencia",
        "licenza",
        "mentions-legales",
        "note-legali",
        "termos",
        "privacidad",
        "imprint",
        "impressum",
    ]
    .iter()
    .any(|k| u.contains(k))
}

/// Por qué un sitio queda fuera: la regla, la URL donde se vio y el trozo.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Reserved {
    pub rule: String,
    pub url: String,
    pub text: String,
}

/// Decide por sitio a partir de sus páginas: una reserva fuerte basta; la
/// débil, en un aviso legal o en 3 páginas distintas del sitio.
#[derive(Debug, Default)]
pub struct Tracker {
    weak: HashMap<String, (u32, Reserved)>,
    pub reserved: BTreeMap<String, Reserved>,
}

impl Tracker {
    /// Mira una página de `host`. Devuelve `true` si el sitio acaba de quedar
    /// reservado con ella.
    pub fn page(&mut self, host: &str, url: &str, text: &str) -> bool {
        if self.reserved.contains_key(host) {
            return false;
        }
        let Some((rule, frag)) = find(text) else {
            return false;
        };
        let r = Reserved {
            rule: rule.to_string(),
            url: url.to_string(),
            text: frag.chars().take(300).collect(),
        };
        if is_strong(rule, url) {
            self.reserved.insert(host.to_string(), r);
            return true;
        }
        let e = self.weak.entry(host.to_string()).or_insert((0, r));
        e.0 += 1;
        if e.0 >= 3 {
            let r = e.1.clone();
            self.reserved.insert(host.to_string(), r);
            return true;
        }
        false
    }

    pub fn merge(&mut self, other: Tracker) {
        for (h, r) in other.reserved {
            self.reserved.entry(h).or_insert(r);
        }
        for (h, (n, r)) in other.weak {
            if self.reserved.contains_key(&h) {
                continue;
            }
            let e = self.weak.entry(h.clone()).or_insert((0, r));
            e.0 += n;
            if e.0 >= 3 {
                let r = e.1.clone();
                self.reserved.insert(h, r);
            }
        }
    }
}

/// Una línea de `reservas.tsv`: host, regla, URL y trozo.
pub fn tsv_line(host: &str, r: &Reserved) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    format!(
        "{host}\t{}\t{}\t{}",
        clean(&r.rule),
        clean(&r.url),
        clean(&r.text)
    )
}

/// Hosts de un `reservas.tsv` (primera columna).
pub fn read_hosts(path: &Path) -> io::Result<HashSet<String>> {
    Ok(fs::read_to_string(path)?
        .lines()
        .filter_map(|l| l.split('\t').next())
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty() && !h.starts_with('#'))
        .collect())
}

/// Mira todas las páginas HTML de unos WARC, en paralelo, y devuelve los
/// sitios con reserva. Se lee el texto entero de la página (el pie incluido),
/// no solo el contenido principal.
pub fn scan_warcs(files: &[PathBuf], jobs: usize, progress: &(dyn Fn(usize) + Sync)) -> Tracker {
    let next = AtomicUsize::new(0);
    let total = Mutex::new(Tracker::default());
    std::thread::scope(|sc| {
        for _ in 0..jobs.max(1) {
            sc.spawn(|| {
                let mut local = Tracker::default();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(f) = files.get(i) else { break };
                    if i % 100 == 0 {
                        progress(i);
                    }
                    let Ok(reader) = crate::warc::open(f) else {
                        continue;
                    };
                    for rec in reader {
                        let Ok(rec) = rec else { break };
                        if rec.warc_type() != Some("response") {
                            continue;
                        }
                        let (Some(uri), Some(resp)) =
                            (rec.target_uri(), crate::http::Response::parse(&rec.body))
                        else {
                            continue;
                        };
                        let Ok(u) = url::Url::parse(uri) else {
                            continue;
                        };
                        let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
                        let html = crate::extract::decode(resp.body, resp.charset().as_deref());
                        let page = crate::extract::html(&html);
                        local.page(&host, uri, &page.text);
                    }
                }
                total.lock().unwrap().merge(local);
            });
        }
    });
    total.into_inner().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_real_reservations() {
        for t in [
            "GCiencia realiza unha reserva expresa das reproducións e usos das obras e outras prestacións accesibles desde este sitio web a medios de lectura mecánica ou outros medios que resulten adecuados a tal fin de conformidade co artigo 67.3 da Real Decreto - lei 24/2021, do 2 de novembro",
            "De conformidad con el artículo 67.3 del Real Decreto-ley 24/2021, de 2 de noviembre, la reproducción y utilización de los contenidos de este portal mediante técnicas de minería de textos y datos, web scraping, crawling u otros procedimientos queda expresamente prohibida.",
            "The provisions in this clause should be treated as an express reservation of our rights in this regard, including for the purposes of Article 4(3) of Digital Copyright Directive ((EU) 2019/790).",
            "Sociedad Española de Radiodifusión SLU también realiza una reserva expresa de las reproducciones y usos de las obras y otras prestaciones accesibles desde este sitio web, así como frente a cualquier utilización de sus contenidos por tecnologías de inteligencia artificial.",
            "We expressly reserve all rights to use our content for text and data mining, including the training of AI models.",
            "Queda prohibido el uso de los contenidos de esta web para el entrenamiento de sistemas de inteligencia artificial.",
            "De conformidad con el artículo 67.3 del Real Decreto-ley 24/2021, de 2 de noviembre, la reproducción y utilización de los contenidos de este portal mediante técnicas de minería de textos y datos, web scraping, crawling u otros procedimientos automatizados de extracción o tratamiento de información está expresamente reservada en favor de HENNEO MAGAZINES.",
        ] {
            assert!(reservation(t).is_some(), "no la ve: {t}");
        }
    }

    #[test]
    fn ignores_texts_about_the_law_or_mining() {
        for t in [
            "A normativa sobre minería de textos e datos, vixente desde o 7 de xuño de 2021 en virtude dos artigos 3 e 4 da Directiva (UE) 2019/790 sobre os dereitos de autor no mercado único dixital, tamén fai que resulte fácil.",
            "Implantar un mecanismo de inclusión voluntaria para os autores. Durante o período de transición, implementar a «reserva de dereitos mediante a utilización de medios de lectura mecánica» prevista pola lei.",
            "Este trabajo aplica técnicas de minería de datos y aprendizaje automático a registros clínicos para detectar patrones de riesgo.",
            "Tal y como disponía el Real Decreto-ley 20/1977, las candidaturas se articularon como listas cerradas y su presentación se reservaba a los partidos.",
            "A) YOU MAY DISTRIBUTE ELECTRONIC AND MACHINE READABLE COPIES OF THIS ETEXT FOR PERSONAL USE ONLY. PROHIBITED USES ARE LISTED BELOW.",
            "Para ofrecer las mejores experiencias, utilizamos tecnologías como las cookies para almacenar y/o acceder a la información del dispositivo.",
            "© Todos los derechos reservados.",
        ] {
            assert!(reservation(t).is_none(), "falso positivo: {t}");
        }
        // Las piezas sueltas por un documento largo no cuentan.
        let long = format!(
            "{} El artículo 67,3 del informe. {} Se reserva el derecho a cambiar el horario. {}",
            "Texto de relleno sobre la historia del puerto. ".repeat(20),
            "Más relleno. ".repeat(40),
            "Fin del documento sobre el Real Decreto de 1977."
        );
        assert!(reservation(&long).is_none());
        assert!(!cites_67_3("cuentas: 1.267.3 euros según el real decreto"));
        // Una noticia sobre la ley, sin el propio sitio: solo la débil.
        assert_eq!(
            reservation("El artículo 67.3 del Real Decreto-ley 24/2021 permite que los autores lo dejen reservado de forma expresa."),
            Some(WEAK)
        );
    }

    #[test]
    fn tracker_by_site() {
        let strong = "GCiencia realiza unha reserva expresa das reproducións e usos das obras accesibles desde este sitio web de conformidade co artigo 67.3 da Real Decreto - lei 24/2021.";
        let weak = "Queda prohibido el uso de los contenidos de esta web para el entrenamiento de sistemas de inteligencia artificial.";
        let mut t = Tracker::default();
        assert!(t.page("gciencia.com", "https://gciencia.com/a", strong));
        assert!(
            !t.page("gciencia.com", "https://gciencia.com/b", strong),
            "ya estaba"
        );
        assert!(!t.page("x.es", "https://x.es/1", weak));
        assert!(!t.page("x.es", "https://x.es/2", weak));
        let mut t2 = Tracker::default();
        assert!(!t2.page("x.es", "https://x.es/3", weak));
        t.merge(t2);
        assert!(t.reserved.contains_key("x.es"), "3 páginas entre dos hilos");
        assert!(!t.reserved.contains_key("y.es"));
        let line = tsv_line("gciencia.com", &t.reserved["gciencia.com"]);
        assert!(line.starts_with("gciencia.com\tart. 67.3 TRLPI\thttps://gciencia.com/a\t"));
    }

    #[test]
    fn weak_rule_needs_legal_page() {
        let t = "Queda prohibido el uso de los contenidos de esta web para el entrenamiento de sistemas de inteligencia artificial.";
        let r = reservation(t).unwrap();
        assert_eq!(r, WEAK);
        assert!(!is_strong(r, "https://ejemplo.es/noticias/ia"));
        assert!(is_strong(r, "https://ejemplo.es/aviso-legal"));
        assert!(is_strong("art. 67.3 TRLPI", "https://ejemplo.es/"));
    }
}
