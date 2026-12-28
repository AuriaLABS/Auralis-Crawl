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
    "select", "textarea", "button",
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
        // Buscar `;` por bytes: cortar `rest` en 12 bytes podría partir un
        // carácter UTF-8.
        let end = rest.as_bytes()[..rest.len().min(12)]
            .iter()
            .position(|&b| b == b';');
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

/// Un bloque de texto de la página (párrafo, elemento de lista, celda…).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Block {
    pub text: String,
    /// Caracteres de `text` que estaban dentro de un enlace.
    pub link_chars: usize,
    /// Dentro de `nav`, `footer`, `aside` o de un elemento cuya clase o id
    /// indica menú, pie, cookies, compartir, publicidad…
    pub boilerplate: bool,
    /// `h1`–`h6`.
    pub heading: bool,
    /// `li`, `dd` o `dt`.
    pub list_item: bool,
}

/// Elementos que siempre son navegación o accesorios de la página.
const BOILER_TAGS: &[&str] = &["nav", "footer", "aside", "menu"];

/// Palabras de clase o id que marcan accesorios. Se buscan como palabra o
/// trozo separado por `-`/`_` (`site-footer`, `cookie_banner`, `navbar`…).
const BOILER_WORDS: &[&str] = &[
    "nav",
    "navbar",
    "navigation",
    "menu",
    "footer",
    "sidebar",
    "breadcrumb",
    "breadcrumbs",
    "cookie",
    "cookies",
    "consent",
    "share",
    "sharing",
    "sharedaddy",
    "social",
    "related",
    "advert",
    "ads",
    "ad",
    "promo",
    "sponsor",
    "newsletter",
    "subscribe",
    "comments",
    "comment",
    "pagination",
    "pager",
    "toolbar",
    "skip",
    "masthead",
    "popup",
    "modal",
];

/// Elementos que nunca se marcan como accesorio por su clase: las plantillas
/// ponen en `body` clases como `one-sidebar` y el contenido va en `main` y
/// `article`. (`widget` y `banner` tampoco cuentan: Blogger y Elementor
/// envuelven el artículo en `widget`, y `banner` aparece en clases de
/// maquetación como `below-banner`.)
const NEVER_BOILER: &[&str] = &["html", "body", "main", "article", "form"];

/// Elementos que no se cierran (no van a la pila).
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Palabras de clase o id que indican contenido: si aparecen, el nombre no
/// cuenta como accesorio (`content-sidebar-wrap`, `post-navigation-text`…).
const CONTENT_WORDS: &[&str] = &[
    "content",
    "main",
    "article",
    "post",
    "entry",
    "story",
    "text",
    "body",
    "blog",
    "product",
    "description",
    "page",
];

/// ¿Un nombre de clase o id (`site-footer`, `cookie_banner`, `navbar`) indica
/// accesorio? Solo si la palabra negativa va al principio o al final del
/// nombre y no hay ninguna de contenido: `tab-menu--product` y
/// `content-sidebar-wrap` no cuentan.
fn boiler_name(name: &str) -> bool {
    let parts: Vec<&str> = name.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| CONTENT_WORDS.contains(p)) {
        return false;
    }
    let edge = [parts.first(), parts.last()];
    edge.iter().flatten().any(|p| BOILER_WORDS.contains(p))
}

fn is_boiler_attr(a: &[(String, String)]) -> bool {
    let check = |v: &str| v.to_ascii_lowercase().split_whitespace().any(boiler_name);
    attr(a, "class").is_some_and(check)
        || attr(a, "id").is_some_and(check)
        || attr(a, "role").is_some_and(|r| {
            matches!(
                r,
                "navigation" | "banner" | "contentinfo" | "complementary" | "search"
            )
        })
        || attr(a, "aria-hidden") == Some("true")
        || attr(a, "hidden").is_some()
}

struct Builder {
    blocks: Vec<Block>,
    cur: String,
    link_chars: usize,
}

impl Builder {
    fn push_text(&mut self, raw: &str, in_link: bool) {
        let t = decode_entities(raw);
        if in_link {
            self.link_chars += t.chars().filter(|c| !c.is_whitespace()).count();
        }
        self.cur.push_str(&t);
    }

    fn flush(&mut self, boilerplate: bool, heading: bool, list_item: bool) {
        let text = normalize(&self.cur).replace('\n', " ");
        if !text.is_empty() {
            let visible = text.chars().filter(|c| !c.is_whitespace()).count();
            self.blocks.push(Block {
                link_chars: self.link_chars.min(visible),
                text,
                boilerplate,
                heading,
                list_item,
            });
        }
        self.cur.clear();
        self.link_chars = 0;
    }
}

/// Extrae los bloques y las señales de una página HTML ya decodificada.
/// `Page::text` lleva todos los bloques, un bloque por línea; para quedarse
/// solo con el contenido principal, ver [`crate::content`].
pub fn html(src: &str) -> Page {
    let (page, _) = html_blocks(src);
    page
}

/// Como [`html`], y devuelve además los bloques con su contexto.
pub fn html_blocks(src: &str) -> (Page, Vec<Block>) {
    let mut page = Page::default();
    let mut b = Builder {
        blocks: Vec::new(),
        cur: String::new(),
        link_chars: 0,
    };
    // Pila de elementos abiertos: (nombre, ¿accesorio?).
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut boiler_depth = 0usize;
    let mut link_depth = 0usize;
    let mut heading = false;
    let mut list_item = false;
    let mut skip_until: Option<String> = None;
    let mut in_title = false;
    let mut title = String::new();
    let mut i = 0;
    let bytes = src.as_bytes();

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let next = src[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            if skip_until.is_none() {
                b.push_text(&src[i..next], link_depth > 0);
            } else if in_title {
                title.push_str(&src[i..next]);
            }
            i = next;
            continue;
        }
        if src[i..].starts_with("<!--") {
            i = src[i + 4..]
                .find("-->")
                .map(|p| i + 4 + p + 3)
                .unwrap_or(bytes.len());
            continue;
        }
        // Un `>` dentro de un atributo entrecomillado no cierra la etiqueta.
        let close = match crate::compact::tag_end_opt(bytes, i) {
            Some(e) => e - 1,
            None => break,
        };
        let tag = &src[i + 1..close];
        i = close + 1;
        let is_end = tag.starts_with('/');
        let self_closing = tag.ends_with('/');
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
            } else if name == "title" && !is_end && until == "head" {
                in_title = true;
            } else if name == "title" && is_end {
                in_title = false;
            } else if name == "meta" && until == "head" {
                meta(&attrs(tag), &mut page);
            }
            continue;
        }

        let block_tag = BLOCK.contains(&name.as_str());
        if block_tag {
            b.flush(boiler_depth > 0, heading, list_item);
        }

        if is_end {
            match name.as_str() {
                "a" => link_depth = link_depth.saturating_sub(1),
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => heading = false,
                "li" | "dd" | "dt" => list_item = false,
                _ => {}
            }
            // Cerrar hasta el elemento con ese nombre, si está abierto.
            if let Some(pos) = stack.iter().rposition(|(n, _)| n == &name) {
                for (_, boiler) in stack.drain(pos..) {
                    if boiler {
                        boiler_depth -= 1;
                    }
                }
            }
            continue;
        }

        match name.as_str() {
            "html" => {
                page.lang = attr(&attrs(tag), "lang").map(|l| l.to_ascii_lowercase());
            }
            "meta" => meta(&attrs(tag), &mut page),
            "title" => {
                // Cortar en un límite de carácter: 4096 bytes más allá puede
                // caer en medio de una letra de varios bytes.
                let mut end = src.len().min(i + 4096);
                while !src.is_char_boundary(end) {
                    end -= 1;
                }
                let lower = src[i..end].to_ascii_lowercase();
                if let Some(p) = lower.find("</title>") {
                    title.push_str(&src[i..i + p]);
                    i += p + "</title>".len();
                }
                continue;
            }
            "a" if !self_closing => link_depth += 1,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => heading = true,
            "li" | "dd" | "dt" => list_item = true,
            n if SKIP.contains(&n) && !self_closing => {
                skip_until = Some(n.to_string());
                continue;
            }
            _ => {}
        }

        if !self_closing && !VOID.contains(&name.as_str()) {
            let boiler = BOILER_TAGS.contains(&name.as_str())
                || (!NEVER_BOILER.contains(&name.as_str()) && is_boiler_attr(&attrs(tag)));
            if boiler {
                boiler_depth += 1;
            }
            stack.push((name, boiler));
        }
    }
    b.flush(boiler_depth > 0, heading, list_item);

    let t = normalize(&decode_entities(&title));
    if !t.is_empty() {
        page.title = Some(t);
    }
    page.text = b
        .blocks
        .iter()
        .map(|bl| bl.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (page, b.blocks)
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
    fn entities_next_to_multibyte_chars() {
        // Antes: pánico al cortar en el byte 12, en medio de un carácter de 2 bytes.
        let s = "a &xy\u{a0}\u{a0}\u{a0}\u{a0}\u{a0}";
        assert_eq!(decode_entities(s), s);
        assert_eq!(decode_entities("&ntilde;&ntilde;ñ&amp;"), "ñññ&");
    }

    #[test]
    fn boilerplate_class_names() {
        for yes in [
            "site-footer",
            "cookie_banner",
            "navbar",
            "header-menu",
            "share",
        ] {
            assert!(boiler_name(yes), "{yes}");
        }
        for no in [
            "content-sidebar-wrap",
            "tab-menu--product",
            "post-navigation-text",
            "widget",
        ] {
            assert!(!boiler_name(no), "{no}");
        }
    }

    #[test]
    fn body_class_and_form_wrapper_keep_content() {
        // Plantillas que ponen `one-sidebar` en body y ASP.NET, que envuelve la
        // página en un <form>.
        let (_, blocks) = html_blocks(
            r#"<body class="one-sidebar"><form id="aspnetForm"><article><p>Texto del artículo.</p></article></form></body>"#,
        );
        assert_eq!(blocks.len(), 1);
        assert!(!blocks[0].boilerplate);
    }

    #[test]
    fn long_title_cut_inside_multibyte_char() {
        // Antes: pánico al cortar la búsqueda de </title> a 4096 bytes, en
        // medio de una «í». Pasó con un WARC real de Common Crawl.
        for pad in 0..4 {
            let body = format!("{}{}", "a".repeat(4090 + pad), "í".repeat(10));
            let (page, _) = html_blocks(&format!("<html><title>{body}"));
            assert!(page.title.is_none());
            let (page, _) = html_blocks(&format!("<title>Título</title><p>{body}</p>"));
            assert_eq!(page.title.as_deref(), Some("Título"));
        }
    }

    #[test]
    fn unknown_entities_survive() {
        assert_eq!(decode_entities("a &foo; b & c &amp;"), "a &foo; b & c &");
    }

    #[test]
    fn gt_inside_quoted_attribute_does_not_close_the_tag() {
        let (p, _) = html_blocks(
            "<body><p>Antes <img alt=\"una foto > de la\nplaza\" class=\"x\"> después</p></body>",
        );
        assert_eq!(p.text.trim(), "Antes después");
    }
}
