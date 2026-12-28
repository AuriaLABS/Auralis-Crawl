//! Pares imagen-texto para la etapa multimodal (C4): de cada página HTML de
//! un WARC, las imágenes con un texto que las describe, el `alt` o el
//! `<figcaption>` de su `<figure>`.
//!
//! No descarga las imágenes: deja su URL, el texto, la página de origen y la
//! licencia que declare la página (`rel="license"`). La descarga es un paso
//! aparte, con las mismas reglas que el rastreo.
//!
//! Se descartan:
//! - páginas con `noai`, `noimageai`, `notrain` o `noml` (cabecera o
//!   `<meta>`) o con reserva TDM;
//! - imágenes `data:`, SVG, GIF e iconos (menos de 128 px de ancho o alto si
//!   la página lo dice, o una ruta con logo, icon, avatar, sprite…);
//! - textos de menos de 4 palabras o más de 80, que son un nombre de fichero,
//!   o que solo dicen «imagen», «foto», «logo»…;
//! - repetidos: la misma imagen o el mismo texto dentro de una tanda.
//!
//! Al texto se le borran los datos personales ([`crate::pii`]) y, con modelo
//! de idioma, se queda solo el de las lenguas pedidas.

use crate::compact::tag_end_opt;
use crate::extract::{decode, decode_entities};
use crate::http::Response;
use crate::langid::Model;
use crate::robots;
use crate::warc::Record;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use url::Url;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Pair {
    pub image_url: String,
    pub caption: String,
    /// `alt` o `figcaption`.
    pub source: &'static str,
    pub page_url: String,
    /// URL de la licencia de la página (`rel="license"`), si la declara.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warc_date: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Report {
    pub pages: u64,
    pub pages_opted_out: u64,
    pub images: u64,
    pub pairs: u64,
    pub no_text: u64,
    pub bad_image: u64,
    pub bad_text: u64,
    pub language: u64,
    pub duplicate: u64,
    pub pii_redactions: u64,
    pub with_license: u64,
}

pub struct Config {
    pub model: Option<std::sync::Arc<Model>>,
    pub langs: Vec<String>,
    pub min_words: usize,
    pub max_words: usize,
    pub min_side: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: None,
            langs: Vec::new(),
            min_words: 4,
            max_words: 80,
            min_side: 128,
        }
    }
}

/// Exclusión de IA que vale también para imágenes.
pub fn forbids_image_ai(directives: &str) -> bool {
    robots::forbids_ai(directives)
        || directives
            .split([',', ' ', ';'])
            .any(|d| d.trim().eq_ignore_ascii_case("noimageai"))
}

/// Valor de un atributo en una etiqueta de apertura (`<img ...>`).
fn attr(tag: &str, name: &str) -> Option<String> {
    let b = tag.as_bytes();
    let lname = name.to_ascii_lowercase();
    let mut i = 1;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
        i += 1;
    }
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let ns = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        if i == ns {
            break;
        }
        let n = tag[ns..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let s = i + 1;
                let e = b[s..]
                    .iter()
                    .position(|&c| c == q)
                    .map_or(b.len(), |p| s + p);
                val = tag[s..e].to_string();
                i = (e + 1).min(b.len());
            } else {
                let s = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                val = tag[s..i].to_string();
            }
        }
        if n == lname {
            return Some(decode_entities(&val));
        }
    }
    None
}

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('<')
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Palabras de un texto que no dicen nada de la imagen.
const EMPTY_WORDS: &[&str] = &[
    "imagen",
    "imágenes",
    "foto",
    "fotografía",
    "image",
    "photo",
    "picture",
    "img",
    "logo",
    "icono",
    "icon",
    "banner",
    "avatar",
    "thumbnail",
    "miniatura",
    "imatge",
    "imagem",
    "photographie",
    "immagine",
    "de",
    "del",
    "la",
    "el",
    "the",
    "of",
    "a",
    "an",
    "un",
    "una",
];

const ICON_PATH: &[&str] = &[
    "logo",
    "icon",
    "avatar",
    "sprite",
    "favicon",
    "banner",
    "badge",
    "button",
    "pixel",
    "spacer",
    "blank",
    "placeholder",
    "loading",
    "spinner",
    "emoji",
    "flag",
    "social",
];

fn clean_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bad_text(t: &str, cfg: &Config) -> bool {
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() < cfg.min_words || words.len() > cfg.max_words {
        return true;
    }
    let lower = t.to_lowercase();
    // Un nombre de fichero (IMG_1234.jpg, foto-portada_2.png…).
    if [".jpg", ".jpeg", ".png", ".webp", ".gif"]
        .iter()
        .any(|e| lower.contains(e))
        || lower.starts_with("img_")
        || lower.starts_with("dsc")
    {
        return true;
    }
    let meaningful = words
        .iter()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty() && !EMPTY_WORDS.contains(&w.as_str()))
        .count();
    if meaningful < 3 {
        return true;
    }
    // Instrucciones de interfaz («Pulse para acceder», «click here»…).
    const UI: &[&str] = &[
        "pulse ",
        "pulsa ",
        "haga clic",
        "haz clic",
        "click ",
        "clica ",
        "clique ",
        "cliquez",
        "fes clic",
        "premi ",
        "tap to",
        "ver más",
        "leer más",
        "read more",
        "saber más",
    ];
    let lower_sp = format!("{lower} ");
    if UI.iter().any(|u| lower_sp.contains(u)) {
        return true;
    }
    // Listas de etiquetas («acoso, bullying, cerebro»): 2 comas o más y
    // trozos de 2 palabras o menos.
    let parts: Vec<&str> = t
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() >= 3 && parts.iter().all(|p| p.split_whitespace().count() <= 2) {
        return true;
    }
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    letters * 2 < t.chars().count()
}

fn bad_image(u: &Url, w: Option<u32>, h: Option<u32>, cfg: &Config) -> bool {
    if !matches!(u.scheme(), "http" | "https") {
        return true;
    }
    let path = u.path().to_ascii_lowercase();
    if path.ends_with(".svg") || path.ends_with(".gif") || path.ends_with(".ico") {
        return true;
    }
    let file = path.rsplit('/').next().unwrap_or("");
    if ICON_PATH.iter().any(|k| file.contains(k)) {
        return true;
    }
    w.is_some_and(|w| w < cfg.min_side) || h.is_some_and(|h| h < cfg.min_side)
}

fn num(v: Option<String>) -> Option<u32> {
    v.and_then(|s| s.trim().trim_end_matches("px").parse().ok())
}

/// Lo que se saca de una página antes de filtrar.
#[derive(Debug, Default)]
pub struct Raw {
    pub license: Option<String>,
    pub opted_out: bool,
    /// (src, alt, figcaption, width, height)
    pub images: Vec<RawImage>,
    pub base: Option<String>,
    /// Lengua de `<html lang>`, en minúsculas y sin región (`es-MX` → `es`).
    pub html_lang: Option<String>,
}

/// Una imagen tal como sale de la página: src, alt, figcaption, ancho y alto.
pub type RawImage = (
    String,
    Option<String>,
    Option<String>,
    Option<u32>,
    Option<u32>,
);

/// Recorre el HTML y saca imágenes, `alt`, `figcaption`, licencia y metas.
pub fn scan(html: &str) -> Raw {
    let b = html.as_bytes();
    let mut raw = Raw::default();
    let mut i = 0;
    // Imágenes de la <figure> abierta (índices en raw.images).
    // Por cada <figure> abierta: sus imágenes y su pie.
    let mut figure: Vec<(Vec<usize>, Option<String>)> = Vec::new();
    let mut caption: Option<String> = None;
    let mut skip_until: Option<&str> = None;
    while i < b.len() {
        let Some(lt) = b[i..].iter().position(|&c| c == b'<').map(|p| i + p) else {
            if let Some(c) = caption.as_mut() {
                c.push_str(&html[i..]);
            }
            break;
        };
        if let Some(c) = caption.as_mut() {
            c.push_str(&html[i..lt]);
        }
        if b[lt..].starts_with(b"<!--") {
            i = html[lt + 4..]
                .find("-->")
                .map_or(b.len(), |p| lt + 4 + p + 3);
            continue;
        }
        let Some(end) = tag_end_opt(b, lt) else { break };
        let tag = &html[lt..end];
        i = end;
        let name = tag_name(tag);
        let closing = tag.starts_with("</");
        if let Some(u) = skip_until {
            if closing && name == u {
                skip_until = None;
            }
            continue;
        }
        match (name.as_str(), closing) {
            ("script" | "style", false) => {
                skip_until = Some(if name == "script" { "script" } else { "style" })
            }
            ("html", false) => {
                raw.html_lang = attr(tag, "lang")
                    .or_else(|| attr(tag, "xml:lang"))
                    .and_then(|l| {
                        l.split(['-', '_'])
                            .next()
                            .map(|x| x.trim().to_ascii_lowercase())
                    })
                    .filter(|l| !l.is_empty());
            }
            ("base", false) => {
                if raw.base.is_none() {
                    raw.base = attr(tag, "href");
                }
            }
            ("meta", false) => {
                let n = attr(tag, "name").unwrap_or_default().to_ascii_lowercase();
                let c = attr(tag, "content").unwrap_or_default();
                if (n == "robots" || n.ends_with("bot")) && forbids_image_ai(&c) {
                    raw.opted_out = true;
                }
                if n == "tdm-reservation" && c.trim() == "1" {
                    raw.opted_out = true;
                }
            }
            ("link" | "a", false) => {
                let rel = attr(tag, "rel").unwrap_or_default().to_ascii_lowercase();
                if raw.license.is_none() && rel.split_whitespace().any(|r| r == "license") {
                    raw.license = attr(tag, "href");
                }
            }
            ("figure", false) => figure.push((Vec::new(), None)),
            ("figure", true) => {
                if let Some((imgs, cap)) = figure.pop() {
                    // Un pie vale para la figura solo si tiene una imagen.
                    if let (1, Some(c)) = (imgs.len(), cap) {
                        raw.images[imgs[0]].2 = Some(c);
                    }
                }
            }
            ("figcaption", false) if !figure.is_empty() => caption = Some(String::new()),
            ("figcaption", true) => {
                if let (Some(c), Some(f)) = (caption.take(), figure.last_mut()) {
                    let c = clean_text(&decode_entities(&strip_tags(&c)));
                    if !c.is_empty() {
                        f.1 = Some(c);
                    }
                }
            }
            ("img", false) => {
                let Some(src) = attr(tag, "src").filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                let alt = attr(tag, "alt")
                    .map(|a| clean_text(&a))
                    .filter(|a| !a.is_empty());
                raw.images.push((
                    src.trim().to_string(),
                    alt,
                    None,
                    num(attr(tag, "width")),
                    num(attr(tag, "height")),
                ));
                if let Some(f) = figure.last_mut() {
                    f.0.push(raw.images.len() - 1);
                }
            }
            _ => {}
        }
    }
    raw
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Saca pares de WARC, con dedup dentro de la tanda.
pub struct Extractor {
    cfg: Config,
    seen_images: HashSet<[u8; 16]>,
    seen_texts: HashSet<[u8; 16]>,
    pub report: Report,
}

fn key(s: &str) -> [u8; 16] {
    let h = Sha256::digest(s.as_bytes());
    let mut k = [0u8; 16];
    k.copy_from_slice(&h[..16]);
    k
}

impl Extractor {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            seen_images: HashSet::new(),
            seen_texts: HashSet::new(),
            report: Report::default(),
        }
    }

    /// Pares de un registro WARC (vacío si no es una página HTML).
    pub fn record(&mut self, rec: &Record) -> Vec<Pair> {
        if rec.warc_type() != Some("response") {
            return Vec::new();
        }
        let Some(page_url) = rec.target_uri() else {
            return Vec::new();
        };
        let Some(resp) = Response::parse(&rec.body) else {
            return Vec::new();
        };
        let mime = resp.mime().unwrap_or_default();
        if resp.status != 200 || !(mime == "text/html" || mime == "application/xhtml+xml") {
            return Vec::new();
        }
        self.report.pages += 1;
        if resp.headers_all("X-Robots-Tag").any(forbids_image_ai)
            || resp.header("tdm-reservation").map(str::trim) == Some("1")
        {
            self.report.pages_opted_out += 1;
            return Vec::new();
        }
        let html = decode(resp.body, resp.charset().as_deref());
        self.page(page_url, &html, rec.date())
    }

    /// Pares de una página ya decodificada.
    pub fn page(&mut self, page_url: &str, html: &str, date: Option<&str>) -> Vec<Pair> {
        let raw = scan(html);
        if raw.opted_out {
            self.report.pages_opted_out += 1;
            return Vec::new();
        }
        let Ok(page) = Url::parse(page_url) else {
            return Vec::new();
        };
        let base = raw
            .base
            .as_deref()
            .and_then(|b| page.join(b).ok())
            .unwrap_or_else(|| page.clone());
        let license = raw
            .license
            .as_deref()
            .and_then(|l| page.join(l).ok())
            .map(|u| u.to_string());
        let html_lang = raw.html_lang.clone();
        let mut out = Vec::new();
        for (src, alt, fig, w, h) in raw.images {
            self.report.images += 1;
            let (text, source) = match (fig, alt) {
                (Some(f), _) if !bad_text(&f, &self.cfg) => (f, "figcaption"),
                (_, Some(a)) => (a, "alt"),
                (Some(f), None) => (f, "figcaption"),
                (None, None) => {
                    self.report.no_text += 1;
                    continue;
                }
            };
            let Ok(mut u) = base.join(&src) else {
                self.report.bad_image += 1;
                continue;
            };
            u.set_fragment(None);
            if bad_image(&u, w, h, &self.cfg) {
                self.report.bad_image += 1;
                continue;
            }
            if bad_text(&text, &self.cfg) {
                self.report.bad_text += 1;
                continue;
            }
            // Con textos cortos el detector se equivoca más (95 % en frases
            // cortas): por debajo de 8 palabras manda el <html lang> de la
            // página si es una de las lenguas que conoce el modelo.
            let words = text.split_whitespace().count();
            let lang = match &self.cfg.model {
                Some(m) => {
                    let from_page = html_lang
                        .clone()
                        .filter(|l| words < 8 && m.langs().contains(l));
                    match from_page.or_else(|| m.guess(&text).map(|g| g.lang)) {
                        Some(l) if self.cfg.langs.is_empty() || self.cfg.langs.contains(&l) => {
                            Some(l)
                        }
                        _ => {
                            self.report.language += 1;
                            continue;
                        }
                    }
                }
                None => html_lang.clone(),
            };
            let (text, counts) = crate::pii::redact(&text);
            self.report.pii_redactions += u64::from(counts.total());
            if !self.seen_images.insert(key(u.as_str()))
                || !self.seen_texts.insert(key(&text.to_lowercase()))
            {
                self.report.duplicate += 1;
                continue;
            }
            if license.is_some() {
                self.report.with_license += 1;
            }
            self.report.pairs += 1;
            out.push(Pair {
                image_url: u.to_string(),
                caption: text,
                source,
                page_url: page_url.to_string(),
                page_license: license.clone(),
                lang,
                width: w,
                height: h,
                warc_date: date.map(str::to_string),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex() -> Extractor {
        Extractor::new(Config::default())
    }

    #[test]
    fn alt_and_figcaption() {
        let html = r#"<html><head><link rel="license" href="https://creativecommons.org/licenses/by/4.0/"></head><body>
            <img src="/logo.png" alt="Logo de la Biblioteca Nacional">
            <img src="/fotos/plaza.jpg" alt="Vista de la plaza mayor llena de gente al atardecer" width="800" height="600">
            <figure><img src="b.jpg" alt="foto"><figcaption>El puente romano de <b>Mérida</b> sobre el río Guadiana</figcaption></figure>
            <img src="data:image/png;base64,xx" alt="una imagen incrustada en la página">
            <img src="/c.jpg" alt="IMG_2345.JPG">
            <figure><figcaption>Retrato de una mujer leyendo junto a la ventana</figcaption><img src="/e.jpg"></figure>
            <img src="/d.jpg" alt="Una niña lee un libro en el parque" width="64" height="64">
            </body></html>"#;
        let p = ex().page("https://e.es/dir/pag.html", html, None);
        let got: Vec<(&str, &str, &str)> = p
            .iter()
            .map(|x| (x.image_url.as_str(), x.caption.as_str(), x.source))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "https://e.es/fotos/plaza.jpg",
                    "Vista de la plaza mayor llena de gente al atardecer",
                    "alt"
                ),
                (
                    "https://e.es/dir/b.jpg",
                    "El puente romano de Mérida sobre el río Guadiana",
                    "figcaption"
                ),
                (
                    "https://e.es/e.jpg",
                    "Retrato de una mujer leyendo junto a la ventana",
                    "figcaption"
                ),
            ]
        );
        assert_eq!(
            p[0].page_license.as_deref(),
            Some("https://creativecommons.org/licenses/by/4.0/")
        );
    }

    #[test]
    fn opt_outs_and_duplicates() {
        let noai = r#"<meta name="robots" content="noimageai"><img src="/a.jpg" alt="Un perro corre por la playa de arena">"#;
        let mut e = ex();
        assert!(e.page("https://e.es/", noai, None).is_empty());
        assert_eq!(e.report.pages_opted_out, 1);
        let html = r#"<img src="/a.jpg" alt="Un perro corre por la playa de arena"><img src="/a.jpg" alt="Otro texto distinto para la misma foto">"#;
        assert_eq!(e.page("https://e.es/", html, None).len(), 1);
        assert_eq!(e.page("https://e.es/otra", html, None).len(), 0);
        assert_eq!(e.report.duplicate, 3);
    }

    #[test]
    fn drops_tag_lists_and_ui_text() {
        let c = Config::default();
        assert!(bad_text("acoso, bullying, cerebro, emociones", &c));
        assert!(bad_text(
            "Imagen identificativa de Historias. Pulse para acceder.",
            &c
        ));
        assert!(!bad_text("Madre elefante junto a su cría en el parque", &c));
        assert_eq!(
            scan(r#"<html lang="es-MX"><body>"#).html_lang.as_deref(),
            Some("es")
        );
    }

    #[test]
    fn redacts_pii_in_captions() {
        let html = r#"<img src="/a.jpg" alt="Escribe a juan.perez@example.com para pedir la foto del concierto">"#;
        let p = ex().page("https://e.es/", html, None);
        assert!(!p[0].caption.contains("juan.perez"), "{}", p[0].caption);
    }

    #[test]
    fn attributes_with_gt_and_entities() {
        assert_eq!(
            attr(r#"<img alt="a &gt; b &amp; c" src='x.jpg'>"#, "alt").as_deref(),
            Some("a > b & c")
        );
        assert_eq!(attr("<img src=x.jpg alt>", "src").as_deref(), Some("x.jpg"));
        assert_eq!(attr("<img src=x.jpg alt>", "alt").as_deref(), Some(""));
    }
}
