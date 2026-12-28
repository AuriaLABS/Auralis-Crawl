//! robots.txt según RFC 9309, más las señales de reserva de derechos para
//! minería de textos y datos (TDM) que el rastreador debe respetar.
//!
//! - Se elige el grupo cuyo `user-agent` coincide con el producto del
//!   rastreador (sin distinguir mayúsculas); si no hay ninguno, el grupo `*`.
//!   Varios grupos con el mismo agente se unen.
//! - Gana la regla con el patrón más largo; si empatan, gana `allow`.
//! - `*` coincide con cualquier secuencia y `$` ancla al final.
//! - `/robots.txt` siempre está permitido.

#[derive(Debug, Clone, PartialEq)]
struct Rule {
    allow: bool,
    pattern: String,
}

#[derive(Debug, Clone, Default)]
struct Group {
    agents: Vec<String>,
    rules: Vec<Rule>,
    crawl_delay: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct Robots {
    groups: Vec<Group>,
    pub sitemaps: Vec<String>,
}

impl Robots {
    pub fn parse(src: &str) -> Self {
        let mut groups: Vec<Group> = Vec::new();
        let mut sitemaps = Vec::new();
        // ¿La última línea con contenido fue un user-agent? Así se agrupan
        // varios user-agent seguidos en un mismo grupo.
        let mut last_was_agent = false;

        for raw in src.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "user-agent" => {
                    if !last_was_agent || groups.is_empty() {
                        groups.push(Group::default());
                    }
                    groups
                        .last_mut()
                        .unwrap()
                        .agents
                        .push(value.to_ascii_lowercase());
                    last_was_agent = true;
                }
                "allow" | "disallow" => {
                    last_was_agent = false;
                    let Some(g) = groups.last_mut() else { continue };
                    // `disallow:` vacío no restringe nada.
                    if value.is_empty() {
                        continue;
                    }
                    g.rules.push(Rule {
                        allow: key == "allow",
                        pattern: normalize_path(value),
                    });
                }
                "crawl-delay" => {
                    last_was_agent = false;
                    if let (Some(g), Ok(d)) = (groups.last_mut(), value.parse::<f64>()) {
                        g.crawl_delay = Some(d);
                    }
                }
                "sitemap" => sitemaps.push(value.to_string()),
                _ => last_was_agent = false,
            }
        }
        Self { groups, sitemaps }
    }

    fn groups_for(&self, product: &str) -> Vec<&Group> {
        let product = product.to_ascii_lowercase();
        let exact: Vec<&Group> = self
            .groups
            .iter()
            .filter(|g| g.agents.iter().any(|a| a == &product))
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        self.groups
            .iter()
            .filter(|g| g.agents.iter().any(|a| a == "*"))
            .collect()
    }

    /// ¿Puede `product` (el token del user-agent, p. ej. `AuralisCrawl`)
    /// pedir `path` (ruta más query, empezando por `/`)?
    pub fn allowed(&self, product: &str, path: &str) -> bool {
        let path = normalize_path(path);
        if path == "/robots.txt" {
            return true;
        }
        let mut best: Option<(usize, bool)> = None;
        for g in self.groups_for(product) {
            for r in &g.rules {
                if matches(&r.pattern, &path) {
                    let len = r.pattern.len();
                    best = match best {
                        Some((l, a)) if l > len || (l == len && a) => Some((l, a)),
                        _ => Some((len, r.allow)),
                    };
                }
            }
        }
        best.map(|(_, a)| a).unwrap_or(true)
    }

    pub fn crawl_delay(&self, product: &str) -> Option<f64> {
        self.groups_for(product)
            .iter()
            .filter_map(|g| g.crawl_delay)
            .reduce(f64::max)
    }
}

/// Normaliza el escapado: `%xx` de caracteres no reservados pasa a ser el
/// carácter; el resto de `%xx` queda en mayúsculas.
fn normalize_path(p: &str) -> String {
    let b = p.as_bytes();
    let mut out = String::with_capacity(p.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = p
                .get(i + 1..i + 3)
                .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()));
            if let Some(hex) = hex {
                let v = u8::from_str_radix(hex, 16).unwrap();
                if v.is_ascii_alphanumeric() || b"-._~".contains(&v) {
                    out.push(v as char);
                } else {
                    out.push('%');
                    out.push_str(&hex.to_ascii_uppercase());
                }
                i += 3;
                continue;
            }
        }
        let c = p[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// ¿Encaja `path` con un patrón de robots.txt (`*` y `$` final)? Normaliza
/// el escapado de los dos. Lo usan también las reglas de TDMRep.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    matches(&normalize_path(pattern), &normalize_path(path))
}

/// Coincidencia de prefijo con `*` y `$` final.
fn matches(pattern: &str, path: &str) -> bool {
    let (pat, anchored) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let parts: Vec<&str> = pat.split('*').collect();
    let mut pos = 0;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            if !path.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if i == parts.len() - 1 && anchored {
            // El último trozo debe estar al final.
            return path.len() >= pos + part.len() && path.ends_with(part);
        } else {
            match path[pos..].find(part) {
                Some(p) => pos += p + part.len(),
                None => return false,
            }
        }
    }
    !anchored || pos == path.len()
}

/// Valores de `X-Robots-Tag` o `<meta name="robots">` que piden excluir el
/// contenido del entrenamiento de IA. No son estándar, pero se respetan.
pub fn forbids_ai(directives: &str) -> bool {
    directives
        .split([',', ' ', ';'])
        .map(|d| d.trim().to_ascii_lowercase())
        .any(|d| matches!(d.as_str(), "noai" | "notrain" | "noml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
User-agent: *
Disallow: /privado/
Allow: /privado/publico
Disallow: /*.pdf$
Crawl-delay: 2

User-agent: GPTBot
User-agent: AuralisCrawl
Disallow: /

Sitemap: https://ejemplo.es/sitemap.xml
";

    #[test]
    fn star_group() {
        let r = Robots::parse(SAMPLE);
        assert!(r.allowed("OtroBot", "/"));
        assert!(!r.allowed("OtroBot", "/privado/x"));
        assert!(r.allowed("OtroBot", "/privado/publico/a"));
        assert!(!r.allowed("OtroBot", "/doc/a.pdf"));
        assert!(r.allowed("OtroBot", "/doc/a.pdf?x=1"));
        assert_eq!(r.crawl_delay("OtroBot"), Some(2.0));
        assert_eq!(r.sitemaps, ["https://ejemplo.es/sitemap.xml"]);
    }

    #[test]
    fn specific_group_wins_and_agents_group_together() {
        let r = Robots::parse(SAMPLE);
        assert!(!r.allowed("auraliscrawl", "/"));
        assert!(!r.allowed("GPTBot", "/cualquier"));
        assert!(r.allowed("AuralisCrawl", "/robots.txt"));
    }

    #[test]
    fn longest_match_and_allow_on_tie() {
        let r = Robots::parse("User-agent: *\nDisallow: /a\nAllow: /a\nDisallow: /ab/c\n");
        assert!(r.allowed("x", "/a/1"));
        assert!(!r.allowed("x", "/ab/cd"));
    }

    #[test]
    fn empty_and_missing() {
        assert!(Robots::parse("").allowed("x", "/a"));
        assert!(Robots::parse("User-agent: *\nDisallow:\n").allowed("x", "/a"));
    }

    #[test]
    fn percent_encoding_is_normalized() {
        let r = Robots::parse("User-agent: *\nDisallow: /%7Euser/\n");
        assert!(!r.allowed("x", "/~user/a"));
    }

    #[test]
    fn ai_directives() {
        assert!(forbids_ai("noindex, noai"));
        assert!(forbids_ai("NOAI"));
        assert!(!forbids_ai("noindex, nofollow"));
    }
}
