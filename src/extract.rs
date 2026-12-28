//! Extracción de texto de HTML, sin dependencias.
//!
//! Es deliberadamente simple: quita `script`, `style`, `head` y similares,
//! convierte las etiquetas de bloque en saltos de línea, decodifica entidades y
//! normaliza espacios. Además recoge las señales que deciden si el documento se
//! puede usar: `<meta name="robots">`, `<meta name="tdm-reservation">` (TDMRep)
//! y el atributo `lang` de `<html>`.
//!
//! Un extractor de contenido principal (quitar menús, pies, publicidad) es el
//! siguiente paso; ver docs/DESIGN.md.

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Page {
    pub text: String,
    pub title: Option<String>,
    pub lang: Option<String>,
    /// Valores de `<meta name="robots">` y `<meta name="...bot">`, en minúsculas.
    pub robots_meta: Vec<String>,
    /// `<meta name="tdm-reservation" content="1">` (W3C TDMRep).
    pub tdm_reserved: bool,
    /// `<meta name="tdm-policy">`, si la página la declara.
    pub tdm_policy: Option<String>,
}

/// Elementos cuyo contenido no es texto del documento.
const SKIP: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "math", "head", "iframe", "object", "canvas",
    "select", "textarea", "button", "form",
];

/// Elementos que separan bloques de texto.
const BLOCK: &[&str] = &[
    "p",
    "div",
    "br",
    "li",
    "ul",
    "ol",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "tr",
    "td",
    "th",
    "table",
    "section",
    "article",
    "header",
    "footer",
    "aside",
    "nav",
    "blockquote",
    "pre",
    "dd",
    "dt",
    "dl",
    "figure",
    "figcaption",
    "main",
    "hr",
    "address",
    "details",
    "summary",
];

/// Decodifica bytes a texto: UTF-8 si es válido o declarado; si no, Windows-1252
/// (superconjunto práctico de ISO-8859-1, habitual en páginas antiguas en español).
pub fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    let declared_latin = matches!(
        charset,
        Some("iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252" | "iso-8859-15")
    );
    if !declared_latin {
        if let Ok(s) = std::str::from_utf8(bytes) {
            return s.to_string();
        }
    }
    bytes.iter().map(|&b| cp1252(b)).collect()
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9f => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

/// Atributos de una etiqueta: `name="v"`, `name='v'`, `name=v` o `name`.
fn attrs(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let s = tag.as_bytes();
    let mut i = 0;
    // Saltar el nombre de la etiqueta.
    while i < s.len() && !s[i].is_ascii_whitespace() {
        i += 1;
    }
    while i < s.len() {
        while i < s.len() && (s[i].is_ascii_whitespace() || s[i] == b'/') {
            i += 1;
        }
        let start = i;
        while i < s.len() && !s[i].is_ascii_whitespace() && s[i] != b'=' && s[i] != b'/' {
            i += 1;
        }
        if start == i {
            break;
        }
        let name = tag[start..i].to_ascii_lowercase();
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < s.len() && s[i] == b'=' {
            i += 1;
            while i < s.len() && s[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < s.len() && (s[i] == b'"' || s[i] == b'\'') {
                let q = s[i];
                i += 1;
                let vs = i;
                while i < s.len() && s[i] != q {
                    i += 1;
                }
                value = tag[vs..i].to_string();
                i += 1;
            } else {
                let vs = i;
                while i < s.len() && !s[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = tag[vs..i].to_string();
            }
        }
        out.push((name, decode_entities(&value)));
    }
    out
}

fn attr<'a>(a: &'a [(String, String)], name: &str) -> Option<&'a str> {
    a.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// Decodifica las entidades con nombre más comunes y todas las numéricas.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let end = rest[..rest.len().min(12)].find(';');
        let decoded = end.and_then(|e| {
            let ent = &rest[1..e];
            let c = if let Some(num) = ent.strip_prefix('#') {
                let n = if let Some(h) = num.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(h, 16).ok()
                } else {
                    num.parse().ok()
                };
                n.and_then(char::from_u32)
            } else {
                named_entity(ent)
            };
            c.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn named_entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "iexcl" => '¡',
        "iquest" => '¿',
        "laquo" => '«',
        "raquo" => '»',
        "ntilde" => 'ñ',
        "Ntilde" => 'Ñ',
        "aacute" => 'á',
        "eacute" => 'é',
        "iacute" => 'í',
        "oacute" => 'ó',
        "uacute" => 'ú',
        "Aacute" => 'Á',
        "Eacute" => 'É',
        "Iacute" => 'Í',
        "Oacute" => 'Ó',
        "Uacute" => 'Ú',
        "uuml" => 'ü',
        "Uuml" => 'Ü',
        "ccedil" => 'ç',
        "Ccedil" => 'Ç',
        "agrave" => 'à',
        "egrave" => 'è',
        "ograve" => 'ò',
        "ordf" => 'ª',
        "ordm" => 'º',
        "deg" => '°',
        "euro" => '€',
        "copy" => '©',
        "reg" => '®',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "middot" => '·',
        _ => return None,
    })
}

/// Extrae el texto y las señales de una página HTML ya decodificada.
pub fn html(src: &str) -> Page {
    let mut page = Page::default();
    let mut text = String::with_capacity(src.len() / 3);
    let mut skip_until: Option<String> = None;
    let mut in_title = false;
    let mut title = String::new();
    let mut i = 0;
    let b = src.as_bytes();

    while i < b.len() {
        if b[i] != b'<' {
            let next = src[i..].find('<').map(|p| i + p).unwrap_or(b.len());
            if skip_until.is_none() {
                text.push_str(&src[i..next]);
            } else if in_title {
                title.push_str(&src[i..next]);
            }
            i = next;
            continue;
        }
        // Comentario.
        if src[i..].starts_with("<!--") {
            i = src[i + 4..]
                .find("-->")
                .map(|p| i + 4 + p + 3)
                .unwrap_or(b.len());
            continue;
        }
        let close = match src[i..].find('>') {
            Some(p) => i + p,
            None => break,
        };
        let tag = &src[i + 1..close];
        i = close + 1;
        let is_end = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }

        if let Some(until) = &skip_until {
            if is_end && &name == until {
                skip_until = None;
                in_title = false;
                text.push('\n');
            } else if name == "title" && !is_end && until == "head" {
                in_title = true;
            } else if name == "title" && is_end {
                in_title = false;
            } else if name == "meta" && until == "head" {
                meta(&attrs(tag), &mut page);
            }
            continue;
        }

        match name.as_str() {
            "html" if !is_end => {
                page.lang = attr(&attrs(tag), "lang").map(|l| l.to_ascii_lowercase());
            }
            "meta" => meta(&attrs(tag), &mut page),
            "title" if !is_end => {
                // <title> fuera de <head>: leerlo hasta </title>.
                let end = src[i..]
                    .to_ascii_lowercase()
                    .find("</title>")
                    .map(|p| i + p);
                if let Some(end) = end {
                    title.push_str(&src[i..end]);
                    i = end + "</title>".len();
                }
            }
            n if !is_end && SKIP.contains(&n) && !tag.ends_with('/') => {
                skip_until = Some(n.to_string());
            }
            n if BLOCK.contains(&n) => text.push('\n'),
            _ => {}
        }
    }

    let t = normalize(&decode_entities(&title));
    if !t.is_empty() {
        page.title = Some(t);
    }
    page.text = normalize(&decode_entities(&text));
    page
}

fn meta(a: &[(String, String)], page: &mut Page) {
    let Some(name) = attr(a, "name").map(|n| n.to_ascii_lowercase()) else {
        return;
    };
    let content = attr(a, "content").unwrap_or("").trim();
    if name == "robots" || name.ends_with("bot") {
        page.robots_meta.push(content.to_ascii_lowercase());
    } else if name == "tdm-reservation" {
        page.tdm_reserved = content == "1";
    } else if name == "tdm-policy" && !content.is_empty() {
        page.tdm_policy = Some(content.to_string());
    }
}

/// Espacios: colapsa cada línea y quita las vacías. Queda un bloque (párrafo)
/// por línea, el formato de los corpus de Auralis.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let collapsed = line
            .split(|c: char| c.is_whitespace())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if collapsed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&collapsed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_without_scripts_and_with_blocks() {
        let p = html(
            r#"<html lang="es-ES"><head><title>Prueba &amp; más</title>
            <style>p{color:red}</style></head><body><nav>Inicio</nav>
            <p>Hola,&nbsp;mundo.</p><script>var x = "<p>no</p>";</script>
            <p>Segunda <b>línea</b> &#241; &#xE9;</p><!-- comentario --></body></html>"#,
        );
        assert_eq!(p.lang.as_deref(), Some("es-es"));
        assert_eq!(p.title.as_deref(), Some("Prueba & más"));
        assert_eq!(p.text, "Inicio\nHola, mundo.\nSegunda línea ñ é");
    }

    #[test]
    fn reads_rights_signals() {
        let p = html(
            r#"<html><head><meta name="robots" content="NOAI, noimageai">
            <meta name="tdm-reservation" content="1">
            <meta name="tdm-policy" content="https://ejemplo.es/tdm.json"></head>
            <body>x</body></html>"#,
        );
        assert_eq!(p.robots_meta, ["noai, noimageai"]);
        assert!(p.tdm_reserved);
        assert_eq!(p.tdm_policy.as_deref(), Some("https://ejemplo.es/tdm.json"));
    }

    #[test]
    fn decodes_latin1() {
        assert_eq!(decode(b"Espa\xf1a \x80", Some("iso-8859-1")), "España €");
        assert_eq!(decode("España".as_bytes(), None), "España");
        assert_eq!(decode(b"Espa\xf1a", None), "España");
    }

    #[test]
    fn unknown_entities_survive() {
        assert_eq!(decode_entities("a &foo; b & c &amp;"), "a &foo; b & c &");
    }
}
