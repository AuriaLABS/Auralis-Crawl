//! Pares imagen-texto de Wikimedia Commons, del volcado oficial de
//! CirrusSearch (`commonswiki_file`), sin rastrear el sitio:
//!
//! `https://dumps.wikimedia.org/other/cirrus_search_index/FECHA/index_name=commonswiki_file/commonswiki_file-FECHA-NNNNN.json.bz2`
//!
//! De cada fichero de imagen se toman los textos escritos por personas en las
//! lenguas pedidas: el pie (*caption*, campo `descriptions`) y la descripción
//! de la plantilla `{{Information}}` (`{{es|...}}` en `source_text`). La
//! licencia es la de la imagen, de sus plantillas (`Cc-by-sa-4.0`, `Cc-zero`,
//! `PD-...`) o de su declaración estructurada (P275); las que no son libres o
//! no se reconocen quedan fuera. Se borran datos personales del texto.
//!
//! La salida tiene el formato de `pairs` (una línea JSON por par) y un informe
//! por lengua y licencia. No descarga imágenes.

use crate::langid::Model;
use crate::remote::{Fetcher, ResumableReader};
use bzip2::read::MultiBzDecoder;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::Arc;

pub const BASE: &str = "https://dumps.wikimedia.org/other/cirrus_search_index";

pub fn chunk_url(date: &str, n: usize) -> String {
    format!("{BASE}/{date}/index_name=commonswiki_file/commonswiki_file-{date}-{n:05}.json.bz2")
}

/// Fechas del índice de volcados (`YYYYMMDD/`), de la más nueva a la más vieja.
pub fn listing_dates(html: &str) -> Vec<String> {
    let mut v: Vec<String> = html
        .split("href=\"")
        .skip(1)
        .filter_map(|h| {
            let d: String = h.chars().take_while(|c| c.is_ascii_digit()).collect();
            (d.len() == 8 && h[8..].starts_with('/')).then_some(d)
        })
        .collect();
    v.sort();
    v.dedup();
    v.reverse();
    v
}

/// El volcado más reciente que ya tiene el índice de ficheros de Commons.
pub fn latest_date() -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .user_agent(crate::remote::USER_AGENT)
        .timeout_connect(std::time::Duration::from_secs(30))
        .timeout_read(std::time::Duration::from_secs(60))
        .build();
    let html = agent
        .get(&format!("{BASE}/"))
        .call()
        .map_err(|e| format!("{BASE}/: {e}"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    for d in listing_dates(&html).into_iter().take(6) {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if agent.head(&chunk_url(&d, 0)).call().is_ok() {
            return Ok(d);
        }
    }
    Err("no encuentro un volcado reciente de commonswiki_file".into())
}

#[derive(Debug, Serialize, PartialEq)]
pub struct CommonsPair {
    pub image_url: String,
    pub caption: String,
    /// `caption` o `description`.
    pub source: &'static str,
    pub page_url: String,
    pub page_license: String,
    pub license_name: String,
    pub lang: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Report {
    pub docs: u64,
    pub files: u64,
    pub images: u64,
    pub too_small: u64,
    pub no_text: u64,
    pub no_free_license: u64,
    /// Textos en otra lengua que la declarada (con modelo de lengua).
    pub wrong_lang: u64,
    pub images_with_pairs: u64,
    pub pairs: u64,
    pub pii_redactions: u64,
    pub by_lang: BTreeMap<String, u64>,
    pub by_license: BTreeMap<String, u64>,
    pub by_source: BTreeMap<String, u64>,
}

/// Licencia libre de una plantilla de Commons: (nombre, URL).
pub fn template_license(t: &str) -> Option<(String, String)> {
    let t = t
        .rsplit(':')
        .next()
        .unwrap_or(t)
        .trim()
        .to_ascii_lowercase();
    let t = t.replace([' ', '_'], "-");
    if t == "cc-zero" || t == "cc0" || t.starts_with("cc-zero-") {
        return Some((
            "CC0-1.0".into(),
            "https://creativecommons.org/publicdomain/zero/1.0/".into(),
        ));
    }
    if t.starts_with("pd-") || t == "public-domain" || t == "pd" {
        return Some((
            "dominio público".into(),
            "https://creativecommons.org/publicdomain/mark/1.0/".into(),
        ));
    }
    for (pre, path, name) in [
        ("cc-by-sa-", "by-sa", "CC-BY-SA"),
        ("cc-by-", "by", "CC-BY"),
    ] {
        if let Some(rest) = t.strip_prefix(pre) {
            // cc-by-sa-4.0, cc-by-3.0-es, cc-by-sa-2.5,2.0,1.0…: la primera versión.
            let v: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if ["1.0", "2.0", "2.5", "3.0", "4.0"].contains(&v.as_str()) {
                return Some((
                    format!("{name}-{v}"),
                    format!("https://creativecommons.org/licenses/{path}/{v}/"),
                ));
            }
        }
    }
    None
}

/// Licencia de la declaración estructurada (P275 y P6216).
fn statement_license(s: &str) -> Option<(String, String)> {
    let (name, url) = match s {
        "P275=Q6938433" => (
            "CC0-1.0",
            "https://creativecommons.org/publicdomain/zero/1.0/",
        ),
        "P275=Q20007257" => ("CC-BY-4.0", "https://creativecommons.org/licenses/by/4.0/"),
        "P275=Q18199165" => (
            "CC-BY-SA-4.0",
            "https://creativecommons.org/licenses/by-sa/4.0/",
        ),
        "P6216=Q19652" => (
            "dominio público",
            "https://creativecommons.org/publicdomain/mark/1.0/",
        ),
        _ => return None,
    };
    Some((name.into(), url.into()))
}

/// Primera licencia libre reconocida del documento.
fn license(doc: &Value) -> Option<(String, String)> {
    let strs = |k: &str| -> Vec<String> {
        doc.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    strs("template")
        .iter()
        .find_map(|t| template_license(t))
        .or_else(|| {
            strs("statement_keywords")
                .iter()
                .find_map(|s| statement_license(s))
        })
}

/// Cuerpo de `{{LENGUA|...}}` en el wikitexto, con llaves anidadas.
fn lang_template<'a>(src: &'a str, lang: &str) -> Option<&'a str> {
    let lower = src.to_ascii_lowercase();
    let pat = format!("{{{{{lang}|");
    let mut from = 0;
    while let Some(i) = lower[from..].find(&pat) {
        let start = from + i + pat.len();
        let b = src.as_bytes();
        let mut depth = 1usize;
        let mut j = start;
        while j + 1 < b.len() {
            if b[j] == b'{' && b[j + 1] == b'{' {
                depth += 1;
                j += 2;
            } else if b[j] == b'}' && b[j + 1] == b'}' {
                depth -= 1;
                if depth == 0 {
                    return src.get(start..j);
                }
                j += 2;
            } else {
                j += 1;
            }
        }
        from = start;
    }
    None
}

/// Quita el marcado de wiki: plantillas, enlaces, negritas, etiquetas.
pub fn strip_wiki(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("1=").unwrap_or(s);
    let s = &keep_link_templates(s);
    let mut out = String::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut depth = 0;
    let mut in_tag = false;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if c == '{' && next == Some('{') {
            depth += 1;
            i += 2;
            continue;
        }
        if c == '}' && next == Some('}') && depth > 0 {
            depth -= 1;
            i += 2;
            continue;
        }
        if depth > 0 {
            i += 1;
            continue;
        }
        if c == '<' {
            in_tag = true;
        } else if c == '>' && in_tag {
            in_tag = false;
            out.push(' ');
        } else if !in_tag {
            out.push(c);
        }
        i += 1;
    }
    // [[destino|texto]] → texto; [[texto]] → texto; [url texto] → texto.
    let mut r = String::new();
    let mut rest = out.as_str();
    while let Some(i) = rest.find("[[") {
        r.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("]]") {
            Some(j) => {
                let inner = &after[..j];
                if !inner.contains(':') || inner.contains('|') {
                    r.push_str(inner.rsplit('|').next().unwrap_or(inner));
                }
                rest = &after[j + 2..];
            }
            None => {
                rest = after;
            }
        }
    }
    r.push_str(rest);
    let mut t = String::new();
    let mut rest = r.as_str();
    while let Some(i) = rest.find("[http") {
        t.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find(']') {
            Some(j) => {
                if let Some(sp) = after[..j].find(' ') {
                    t.push_str(&after[sp + 1..j]);
                }
                rest = &after[j + 1..];
            }
            None => rest = after,
        }
    }
    t.push_str(rest);
    let t = t.replace("'''", "").replace("''", "");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `{{w|destino|texto}}` y `{{w|texto}}` (enlaces a Wikipedia) → texto.
fn keep_link_templates(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(i) = ["{{w|", "{{wikipedia|"]
            .iter()
            .filter_map(|p| lower.find(p).map(|i| (i, p.len())))
            .min()
        else {
            break;
        };
        let (i, plen) = i;
        let after = &rest[i + plen..];
        match after.find("}}") {
            Some(j) if !after[..j].contains("{{") => {
                out.push_str(&rest[..i]);
                let args: Vec<&str> = after[..j].split('|').collect();
                let shown = args.last().copied().unwrap_or("");
                out.push_str(shown.split_once('=').map_or(shown, |(_, v)| v));
                rest = &after[j + 2..];
            }
            _ => {
                out.push_str(&rest[..i + plen]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn good_text(t: &str) -> bool {
    let n = t.chars().count();
    (10..=600).contains(&n) && t.chars().filter(|c| c.is_alphabetic()).count() * 2 >= n
}

fn file_url(title: &str) -> (String, String) {
    let name = title.replace(' ', "_");
    let enc: String = url::form_urlencoded::byte_serialize(name.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    (
        format!("https://commons.wikimedia.org/wiki/Special:FilePath/{enc}?width=384"),
        format!("https://commons.wikimedia.org/wiki/File:{enc}"),
    )
}

/// Pares de un documento del índice.
/// ¿Es inglés un texto declarado en otra lengua? En Commons hay
/// descripciones en inglés dentro de `{{es|...}}`. Se comprueba solo eso:
/// los nombres propios extranjeros despistan al detector en cualquier otra
/// dirección. Solo textos de 6 palabras o más, con el detector seguro
/// (margen de 0,08).
pub fn wrong_lang(model: &Model, lang: &str, text: &str) -> bool {
    if lang == "en" || text.split_whitespace().count() < 6 {
        return false;
    }
    match model.guess(text) {
        Some(g) => g.lang == "en" && g.margin >= 0.08,
        None => false,
    }
}

pub fn doc_pairs(
    doc: &Value,
    langs: &[String],
    min_side: u32,
    model: Option<&Model>,
    r: &mut Report,
) -> Vec<CommonsPair> {
    r.docs += 1;
    if doc.get("namespace").and_then(Value::as_u64) != Some(6) {
        return Vec::new();
    }
    r.files += 1;
    let media = doc
        .get("file_media_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mime = doc.get("file_mime").and_then(Value::as_str).unwrap_or("");
    if !media.eq_ignore_ascii_case("BITMAP")
        || !["image/jpeg", "image/png", "image/webp"].contains(&mime)
    {
        return Vec::new();
    }
    r.images += 1;
    let dim = |k: &str| doc.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;
    let (w, h) = (dim("file_width"), dim("file_height"));
    if w.min(h) < min_side || w.max(h) > 6 * w.min(h) {
        r.too_small += 1;
        return Vec::new();
    }
    let Some(title) = doc.get("title").and_then(Value::as_str) else {
        return Vec::new();
    };
    let mut texts: Vec<(String, &'static str, String)> = Vec::new();
    let desc = doc.get("descriptions").and_then(Value::as_object);
    let src = doc.get("source_text").and_then(Value::as_str).unwrap_or("");
    for l in langs {
        if let Some(arr) = desc.and_then(|d| d.get(l)).and_then(Value::as_array) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    let s = if s.contains("{{") || s.contains("[[") {
                        strip_wiki(s)
                    } else {
                        s.trim().to_string()
                    };
                    texts.push((l.clone(), "caption", s));
                }
            }
        }
        if let Some(body) = lang_template(src, l) {
            texts.push((l.clone(), "description", strip_wiki(body)));
        }
    }
    texts.retain(|(_, _, t)| good_text(t));
    if let Some(m) = model {
        let before = texts.len();
        texts.retain(|(l, _, t)| !wrong_lang(m, l, t));
        r.wrong_lang += (before - texts.len()) as u64;
    }
    if texts.is_empty() {
        r.no_text += 1;
        return Vec::new();
    }
    let Some((license_name, license_url)) = license(doc) else {
        r.no_free_license += 1;
        return Vec::new();
    };
    let (image_url, page_url) = file_url(title);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (lang, source, t) in texts {
        let (t, counts) = crate::pii::redact(&t);
        r.pii_redactions += u64::from(counts.total());
        if !seen.insert((lang.clone(), t.to_lowercase())) {
            continue;
        }
        *r.by_lang.entry(lang.clone()).or_default() += 1;
        *r.by_source.entry(source.to_string()).or_default() += 1;
        out.push(CommonsPair {
            image_url: image_url.clone(),
            caption: t,
            source,
            page_url: page_url.clone(),
            page_license: license_url.clone(),
            license_name: license_name.clone(),
            lang,
            width: w,
            height: h,
        });
    }
    if !out.is_empty() {
        r.images_with_pairs += 1;
        r.pairs += out.len() as u64;
        *r.by_license.entry(license_name).or_default() += 1;
    }
    out
}

/// Lee líneas del índice (JSON; las de acción se saltan) y escribe los pares.
pub fn extract(
    lines: impl Iterator<Item = io::Result<String>>,
    langs: &[String],
    min_side: u32,
    model: Option<&Model>,
    out: &mut dyn Write,
    r: &mut Report,
) -> io::Result<()> {
    for line in lines {
        let line = line?;
        if line.starts_with("{\"index\"") {
            continue;
        }
        let Ok(doc) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Los campos del primer fichero, para ver que el volcado es el esperado.
        if r.files == 0 && doc.get("namespace").and_then(Value::as_u64) == Some(6) {
            if let Some(o) = doc.as_object() {
                let keys: Vec<&str> = o.keys().map(String::as_str).collect();
                eprintln!("  campos: {}", keys.join(", "));
            }
        }
        for p in doc_pairs(&doc, langs, min_side, model, r) {
            serde_json::to_writer(&mut *out, &p)?;
            out.write_all(b"\n")?;
        }
    }
    Ok(())
}

/// Lector de un trozo: URL (en streaming, reanudable) o fichero local.
pub fn open_chunk(
    src: &str,
    fetcher: &Arc<Fetcher>,
) -> io::Result<Box<dyn Iterator<Item = io::Result<String>>>> {
    let raw: Box<dyn Read> = if src.starts_with("http://") || src.starts_with("https://") {
        Box::new(ResumableReader::new(fetcher.clone(), src))
    } else {
        Box::new(std::fs::File::open(src)?)
    };
    let r: Box<dyn Read> = if src.ends_with(".bz2") {
        Box::new(MultiBzDecoder::new(BufReader::new(raw)))
    } else {
        raw
    };
    Ok(Box::new(BufReader::with_capacity(1 << 20, r).lines()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_from_listing() {
        let html = r#"<a href="../">../</a><a href="20261214/">20261214/</a> <a href="20261228/">20261228/</a><a href="x/">x</a>"#;
        assert_eq!(listing_dates(html), vec!["20261228", "20261214"]);
    }

    #[test]
    fn english_inside_other_lang() {
        let mut t = crate::langid::Trainer::new(1 << 12);
        for _ in 0..30 {
            t.add("en", "the view of the old bridge over the river from the north bank at sunset with the town behind");
            t.add("es", "vista del puente viejo sobre el río desde la orilla norte al atardecer con el pueblo detrás");
        }
        let m = t.finish();
        assert!(wrong_lang(
            &m,
            "es",
            "The old bridge over the river at sunset with the town"
        ));
        assert!(!wrong_lang(
            &m,
            "es",
            "El puente viejo sobre el río al atardecer con el pueblo"
        ));
        assert!(!wrong_lang(&m, "es", "Old bridge"), "corto");
        assert!(!wrong_lang(
            &m,
            "en",
            "The old bridge over the river at sunset"
        ));
    }

    #[test]
    fn licenses() {
        assert_eq!(
            template_license("Template:Cc-by-sa-4.0").unwrap().0,
            "CC-BY-SA-4.0"
        );
        assert_eq!(
            template_license("Template:Cc-by-3.0-es").unwrap().1,
            "https://creativecommons.org/licenses/by/3.0/"
        );
        assert_eq!(template_license("Template:Cc-zero").unwrap().0, "CC0-1.0");
        assert_eq!(
            template_license("Template:PD-old-100").unwrap().0,
            "dominio público"
        );
        assert!(template_license("Template:Information").is_none());
        assert!(template_license("Template:GFDL").is_none());
        assert!(template_license("Template:Cc-by-nc-4.0").is_none());
    }

    #[test]
    fn wiki_markup() {
        assert_eq!(
            strip_wiki("1=Vista del '''[[Castro de Baroña|castro]]''' desde el [[mar]]<br/>en [https://x.org verano]{{ref|1}}"),
            "Vista del castro desde el mar en verano"
        );
        let src = "{{Information |description={{es|1=Puente {{w|romano}} sobre el río}} {{gl|Ponte romana sobre o río Miño}} |source=own}}";
        assert_eq!(
            strip_wiki(lang_template(src, "es").unwrap()),
            "Puente romano sobre el río"
        );
        assert_eq!(
            strip_wiki(lang_template(src, "gl").unwrap()),
            "Ponte romana sobre o río Miño"
        );
        assert!(lang_template(src, "pt").is_none());
        assert_eq!(
            strip_wiki(
                "Plage de la Caravelle in {{w|Sainte-Anne, Guadeloupe|Sainte-Anne}}, Guadeloupe"
            ),
            "Plage de la Caravelle in Sainte-Anne, Guadeloupe"
        );
        assert_eq!(strip_wiki("Faro de {{W|Fisterra}}"), "Faro de Fisterra");
    }

    #[test]
    fn pairs_from_docs() {
        let langs = vec!["es".to_string(), "gl".to_string()];
        let doc = serde_json::json!({
            "namespace": 6,
            "title": "Ponte de Ourense.jpg",
            "file_media_type": "BITMAP",
            "file_mime": "image/jpeg",
            "file_width": 4000, "file_height": 3000,
            "descriptions": {"es": ["Puente romano de Ourense al atardecer"], "en": ["Roman bridge"]},
            "source_text": "{{Information|description={{gl|1=Ponte romana de Ourense ao solpor, escribe a foto@example.com}}}}",
            "template": ["Template:Information", "Template:Self", "Template:Cc-by-sa-4.0"]
        });
        let mut r = Report::default();
        let p = doc_pairs(&doc, &langs, 128, None, &mut r);
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!(p[0].lang, "es");
        assert_eq!(p[0].source, "caption");
        assert_eq!(p[1].lang, "gl");
        assert!(!p[1].caption.contains("@example.com"));
        assert_eq!(r.pii_redactions, 1);
        assert_eq!(p[0].license_name, "CC-BY-SA-4.0");
        assert_eq!(
            p[0].image_url,
            "https://commons.wikimedia.org/wiki/Special:FilePath/Ponte_de_Ourense.jpg?width=384"
        );

        // Sin licencia libre, pequeña, o que no es imagen: fuera.
        let mut nolic = doc.clone();
        nolic["template"] = serde_json::json!(["Template:Information", "Template:GFDL"]);
        assert!(doc_pairs(&nolic, &langs, 128, None, &mut r).is_empty());
        assert_eq!(r.no_free_license, 1);
        let mut small = doc.clone();
        small["file_width"] = serde_json::json!(100);
        assert!(doc_pairs(&small, &langs, 128, None, &mut r).is_empty());
        let mut svg = doc.clone();
        svg["file_media_type"] = serde_json::json!("DRAWING");
        assert!(doc_pairs(&svg, &langs, 128, None, &mut r).is_empty());
        // Licencia por declaración estructurada.
        let mut st = doc.clone();
        st["template"] = serde_json::json!([]);
        st["statement_keywords"] = serde_json::json!(["P275=Q6938433"]);
        assert_eq!(
            doc_pairs(&st, &langs, 128, None, &mut r)[0].license_name,
            "CC0-1.0"
        );
    }

    #[test]
    fn extract_skips_index_lines() {
        let lines = vec![
            Ok("{\"index\":{\"_id\":\"1\"}}".to_string()),
            Ok(r#"{"namespace":6,"title":"A.png","file_media_type":"BITMAP","file_mime":"image/png","file_width":800,"file_height":600,"descriptions":{"gl":["Faro de Fisterra coa néboa"]},"template":["Template:Cc-zero"]}"#.to_string()),
        ];
        let mut out = Vec::new();
        let mut r = Report::default();
        extract(
            lines.into_iter(),
            &["gl".to_string()],
            128,
            None,
            &mut out,
            &mut r,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s.lines().count(), 1);
        assert!(s.contains("Faro de Fisterra"));
        assert_eq!(r.by_lang["gl"], 1);
    }
}
