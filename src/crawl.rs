//! Rastreador dirigido: solo los sitios de una lista, con reglas que no se
//! pueden desactivar.
//!
//! - **robots.txt** (RFC 9309) con el token `AuralisCrawl`, por host. Un 4xx
//!   significa sin restricciones; un 5xx o un error de red, que el host no se
//!   rastrea.
//! - **Ritmo**: una petición cada vez por sitio, separadas por el mayor de
//!   `min_delay` y `Crawl-delay`. 429 y 503 esperan (`Retry-After` o el doble
//!   del ritmo) y se reintentan hasta 3 veces.
//! - **Reservas de minería de datos**: `/.well-known/tdmrep.json` (W3C
//!   TDMRep) por host, y las cabeceras `tdm-reservation: 1` y
//!   `X-Robots-Tag: noai`. Lo reservado no se guarda. Las reservas en
//!   `<meta>` las quita después el pipeline.
//! - **Nada detrás de medidas técnicas**: solo GET, sin cookies, sin
//!   formularios; un 401 o 403 se anota y se deja.
//! - **Solo los hosts de la lista**: las redirecciones no se siguen solas;
//!   la nueva URL entra en la cola solo si es de un host permitido.
//! - **Identificable**: `User-Agent: AuralisCrawl/<versión> (+repositorio;
//!   contacto)`.
//!
//! Lo que se guarda es WARC ([`crate::warcwriter`]): el resto del pipeline
//! (`batch`, `dedup`) lo procesa igual que Common Crawl. La cola y las URL
//! visitadas se guardan para poder reanudar.

use crate::langid::Model;
use crate::robots::{self, Robots};
use crate::status;
use crate::warcwriter::WarcWriter;
use crate::USER_AGENT_PRODUCT;
use serde::Deserialize;
use sha2::Digest;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// Un sitio de la lista (`sitios.toml`, sección `[[site]]`).
#[derive(Debug, Clone, Deserialize)]
pub struct Site {
    /// Host principal; también se permiten los hosts de `seeds` y `hosts`.
    pub host: String,
    pub seeds: Vec<String>,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Páginas HTML como mucho que se guardan de este sitio.
    #[serde(default = "default_max_pages")]
    pub max_pages: usize,
    /// Por qué se rastrea (obligatorio: queda en el informe).
    pub reason: String,
    /// Quién lo añadió a la lista.
    #[serde(default)]
    pub owner: String,
    /// Leer también los sitemaps (por defecto sí).
    #[serde(default = "yes")]
    pub sitemaps: bool,
    /// Lenguas que se guardan de este sitio; vacío: las del filtro general.
    /// Los sitios descubiertos llevan las de `--discover-langs`.
    #[serde(default)]
    pub langs: Vec<String>,
}

fn default_max_pages() -> usize {
    1000
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SiteList {
    #[serde(rename = "site", default)]
    pub sites: Vec<Site>,
}

/// La lista de partida de C2 que va dentro del programa
/// (`sitios/c2.toml`).
pub const DEFAULT_SITES: &str = include_str!("../sitios/c2.toml");

/// Contacto por defecto: las incidencias del repositorio, donde se puede
/// pedir que se excluya un sitio.
pub const DEFAULT_CONTACT: &str = "exclusiones: https://github.com/AuriaLABS/Auralis-Crawl/issues";

pub fn load_sites(path: &Path) -> Result<Vec<Site>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_sites(&text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn parse_sites(text: &str) -> Result<Vec<Site>, String> {
    let list: SiteList = toml::from_str(text).map_err(|e| e.to_string())?;
    for s in &list.sites {
        if s.reason.trim().is_empty() {
            return Err(format!("{}: falta reason", s.host));
        }
        if s.seeds.is_empty() {
            return Err(format!("{}: falta al menos una semilla", s.host));
        }
    }
    Ok(list.sites)
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Contacto para pedir exclusiones (correo o URL). Obligatorio.
    pub contact: String,
    /// Mínimo entre dos peticiones a un mismo sitio. El CLI no deja bajar
    /// de 1 s; los tests usan menos con un servidor local.
    pub min_delay: Duration,
    pub max_page_bytes: u64,
    /// Tamaño máximo de un PDF (se guarda solo su texto).
    pub max_pdf_bytes: u64,
    pub timeout: Duration,
    /// Si está, solo se guardan (y se siguen sus enlaces) las páginas cuyo
    /// contenido principal es de una de estas lenguas.
    pub lang_filter: Option<LangFilter>,
}

#[derive(Clone)]
pub struct LangFilter {
    pub model: Arc<Model>,
    pub langs: Vec<String>,
    pub min_margin: f64,
    pub min_fit: f64,
    /// Caracteres mínimos de contenido para decidir; con menos, la página no
    /// se guarda pero sus enlaces sí se siguen (portadas con poco texto).
    pub min_chars: usize,
}

impl std::fmt::Debug for LangFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LangFilter({:?})", self.langs)
    }
}

/// Qué hacer con una página según su lengua.
enum LangVerdict {
    Keep(String),
    /// Poco texto: no se guarda, pero se siguen sus enlaces.
    TooShort,
    Other,
}

/// Un sitio con lenguas propias solo guarda esas.
fn site_lang(v: LangVerdict, langs: &[String]) -> LangVerdict {
    match v {
        LangVerdict::Keep(l) if !langs.is_empty() && !langs.contains(&l) => LangVerdict::Other,
        v => v,
    }
}

fn judge(filter: &LangFilter, html: &str) -> LangVerdict {
    let (_, blocks) = crate::extract::html_blocks(html);
    let text = crate::content::select(&blocks, &crate::content::Params::default()).text;
    judge_text(filter, &text)
}

fn judge_text(filter: &LangFilter, text: &str) -> LangVerdict {
    if text.chars().count() < filter.min_chars {
        return LangVerdict::TooShort;
    }
    match filter.model.guess(text) {
        Some(g)
            if g.margin >= filter.min_margin
                && g.fit >= filter.min_fit
                && filter.langs.contains(&g.lang) =>
        {
            LangVerdict::Keep(g.lang)
        }
        _ => LangVerdict::Other,
    }
}

impl Config {
    pub fn user_agent(&self) -> String {
        format!(
            "{USER_AGENT_PRODUCT}/{} (+https://github.com/AuriaLABS/Auralis-Crawl; {})",
            env!("CARGO_PKG_VERSION"),
            self.contact
        )
    }
}

/// Una regla de `/.well-known/tdmrep.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct TdmRule {
    pub location: String,
    #[serde(rename = "tdm-reservation", default)]
    pub reservation: u8,
    #[serde(rename = "tdm-policy", default)]
    pub policy: Option<String>,
}

/// ¿Reserva TDMRep para esta ruta? Gana la primera regla que encaja.
pub fn tdm_reserved(rules: &[TdmRule], path: &str) -> bool {
    rules
        .iter()
        .find(|r| robots::path_matches(&r.location, path))
        .is_some_and(|r| r.reservation == 1)
}

/// Extensiones que no son páginas: ni se piden.
const SKIP_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "svg", "ico", "bmp", "tif", "tiff", "mp3", "mp4", "avi",
    "mov", "webm", "ogg", "wav", "flac", "zip", "gz", "tgz", "rar", "7z", "tar", "exe", "dmg",
    "iso", "msi", "apk", "css", "js", "json", "woff", "woff2", "ttf", "eot", "doc", "docx", "xls",
    "xlsx", "ppt", "pptx",
];

fn skip_by_extension(u: &Url) -> bool {
    u.path()
        .rsplit('/')
        .next()
        .and_then(|seg| seg.rsplit_once('.'))
        .is_some_and(|(_, ext)| SKIP_EXT.contains(&ext.to_ascii_lowercase().as_str()))
}

/// URL canónica para la cola: sin fragmento.
fn canon(mut u: Url) -> Url {
    u.set_fragment(None);
    u
}

/// Enlaces `<a href>` de una página, resueltos contra `base`, sin los
/// `rel="nofollow"`. Si la página dice `<meta name="robots" content="nofollow">`,
/// ninguno.
pub fn links(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let page_nofollow = lower.match_indices("<meta").any(|(i, _)| {
        let tag = &lower[i..lower[i..].find('>').map_or(lower.len(), |e| i + e)];
        tag.contains("robots") && tag.contains("nofollow")
    });
    if page_nofollow {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (i, _) in lower.match_indices("<a") {
        let after = lower.as_bytes().get(i + 2).copied().unwrap_or(b'>');
        if !after.is_ascii_whitespace() {
            continue;
        }
        let end = lower[i..].find('>').map_or(lower.len(), |e| i + e);
        let tag_l = &lower[i..end];
        if tag_l.contains("nofollow") {
            continue;
        }
        let Some(h) = tag_l.find("href") else {
            continue;
        };
        let rest = &html[i + h + 4..end];
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let value = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
            _ => rest.split(|c: char| c.is_whitespace()).next().unwrap_or(""),
        };
        let value = crate::extract::decode_entities(value.trim());
        if value.is_empty()
            || value.starts_with('#')
            || value.starts_with("javascript:")
            || value.starts_with("mailto:")
        {
            continue;
        }
        if let Ok(u) = base.join(&value) {
            if u.scheme() == "http" || u.scheme() == "https" {
                out.push(canon(u));
            }
        }
    }
    out
}

/// URL de un sitemap (`<loc>`). `index` es true si es un índice de sitemaps.
pub fn sitemap_locs(xml: &str) -> (Vec<String>, bool) {
    let index = xml.contains("<sitemapindex");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(s) = rest.find("<loc>") {
        rest = &rest[s + 5..];
        let Some(e) = rest.find("</loc>") else { break };
        let loc = rest[..e].trim();
        let loc = loc
            .strip_prefix("<![CDATA[")
            .and_then(|l| l.strip_suffix("]]>"))
            .unwrap_or(loc);
        out.push(crate::extract::decode_entities(loc.trim()));
        rest = &rest[e + 6..];
    }
    (out, index)
}

/// Informe de un sitio.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct SiteReport {
    pub host: String,
    pub reason: String,
    pub requests: u64,
    pub stored: u64,
    pub robots_disallowed: u64,
    pub tdm_reserved: u64,
    pub ai_opt_out: u64,
    pub not_html: u64,
    pub off_site: u64,
    pub http_errors: u64,
    pub redirects: u64,
    pub skipped_ext: u64,
    /// Páginas en lenguas que no se buscan (con filtro de lengua).
    pub other_lang: u64,
    /// Páginas con muy poco texto para decidir la lengua: no se guardan,
    /// pero se siguen sus enlaces.
    pub too_short: u64,
    /// PDF guardados (como texto) y PDF sin texto (escaneados, cifrados,
    /// rotos o demasiado grandes).
    pub pdfs: u64,
    pub pdf_no_text: u64,
    /// Páginas guardadas por lengua (con filtro de lengua).
    pub by_lang: std::collections::BTreeMap<String, u64>,
    /// Hosts de fuera del sitio enlazados desde páginas guardadas, con
    /// cuántas veces: de aquí salen los sitios nuevos al explorar.
    #[serde(skip)]
    pub external_hosts: HashMap<String, u32>,
    pub unreachable_hosts: Vec<String>,
    /// Por qué no se pudo leer el robots.txt de cada host inalcanzable.
    pub unreachable_reasons: Vec<String>,
    /// Respuestas por código HTTP (solo de páginas, no de robots.txt).
    pub http_status: std::collections::BTreeMap<u16, u64>,
    pub queue_left: usize,
    /// Páginas guardadas del sitio en total, con las de tandas anteriores.
    pub stored_total: usize,
    /// Se dejó porque las primeras peticiones no dieron ninguna página útil.
    pub gave_up: bool,
    /// Reserva de minería de textos y datos escrita en las páginas (aviso
    /// legal, pie): regla, URL y trozo. El sitio se deja al verla.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_reservation: Option<crate::tdmtext::Reserved>,
    pub warc_files: Vec<String>,
}

pub(crate) struct HostInfo {
    robots: Option<Robots>,
    tdm: Vec<TdmRule>,
}

pub(crate) struct Fetched {
    pub(crate) status: u16,
    pub(crate) reason: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

pub(crate) struct Crawler<'a> {
    cfg: &'a Config,
    agent: ureq::Agent,
    delay: Duration,
    last: Option<Instant>,
    hosts: HashMap<String, HostInfo>,
    report: SiteReport,
}

impl<'a> Crawler<'a> {
    /// Un rastreador para un host, con el ritmo y las reglas de siempre.
    pub(crate) fn new(cfg: &'a Config, host: &str, reason: &str) -> Self {
        Crawler {
            cfg,
            agent: make_agent(cfg),
            delay: cfg.min_delay,
            last: None,
            hosts: HashMap::new(),
            report: SiteReport {
                host: host.to_string(),
                reason: reason.to_string(),
                ..Default::default()
            },
        }
    }

    /// ¿Dejan robots.txt y TDMRep pedir esta URL? `Err` con el motivo.
    pub(crate) fn permits(&mut self, u: &Url) -> Result<(), &'static str> {
        if !self.host_info(u) {
            return Err("sin acceso");
        }
        let host = u.host_str().unwrap_or_default().to_string();
        let hi = &self.hosts[&host];
        if !hi
            .robots
            .as_ref()
            .unwrap()
            .allowed(USER_AGENT_PRODUCT, &path_and_query(u))
        {
            return Err("robots");
        }
        if tdm_reserved(&hi.tdm, u.path()) {
            return Err("tdm");
        }
        Ok(())
    }

    fn wait_turn(&mut self) {
        if let Some(t) = self.last {
            let since = t.elapsed();
            if since < self.delay {
                std::thread::sleep(self.delay - since);
            }
        }
        self.last = Some(Instant::now());
    }

    /// Una petición GET, respetando el ritmo. `Err` es un error de red.
    pub(crate) fn get(&mut self, url: &str) -> Result<Fetched, String> {
        self.wait_turn();
        self.report.requests += 1;
        let resp = match self.agent.get(url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(t)) => return Err(t.to_string()),
        };
        let status = resp.status();
        let reason = resp.status_text().to_string();
        let headers: Vec<(String, String)> = resp
            .headers_names()
            .into_iter()
            .flat_map(|n| {
                resp.all(&n)
                    .into_iter()
                    .map(|v| (n.clone(), v.to_string()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let is_pdf = resp.content_type().eq_ignore_ascii_case("application/pdf");
        let limit = if is_pdf {
            self.cfg.max_pdf_bytes
        } else {
            self.cfg.max_page_bytes
        };
        let mut body = Vec::new();
        resp.into_reader()
            .take(limit + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        // Un PDF cortado no se puede leer: se deja vacío y se descarta.
        if is_pdf && body.len() as u64 > limit {
            body.clear();
        }
        body.truncate(limit as usize);
        Ok(Fetched {
            status,
            reason,
            headers,
            body,
        })
    }

    /// `get` siguiendo hasta 5 redirecciones (para robots.txt y
    /// tdmrep.json, no para páginas).
    fn get_following(&mut self, url: &str) -> Result<Fetched, String> {
        let mut u = Url::parse(url).map_err(|e| e.to_string())?;
        for _ in 0..5 {
            // Un fallo de red se reintenta una vez, pasados unos segundos.
            let f = match self.get(u.as_str()) {
                Ok(f) => f,
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(5).min(self.cfg.timeout));
                    self.get(u.as_str())?
                }
            };
            if !matches!(f.status, 301 | 302 | 303 | 307 | 308) {
                return Ok(f);
            }
            let Some(loc) = header(&f.headers, "location").next() else {
                return Ok(f);
            };
            u = u.join(loc).map_err(|e| e.to_string())?;
        }
        Err("demasiadas redirecciones".into())
    }

    fn host_info(&mut self, u: &Url) -> bool {
        let host = u.host_str().unwrap_or_default().to_string();
        if self.hosts.contains_key(&host) {
            return self.hosts[&host].robots.is_some();
        }
        let origin = u.origin().ascii_serialization();
        // RFC 9309: se siguen hasta 5 redirecciones del robots.txt.
        let robots = match self.get_following(&format!("{origin}/robots.txt")) {
            Ok(f) if f.status == 200 => Ok(Robots::parse(&String::from_utf8_lossy(&f.body))),
            Ok(f) if (400..500).contains(&f.status) => Ok(Robots::default()),
            Ok(f) => Err(format!("robots.txt: HTTP {}", f.status)),
            Err(e) => Err(format!("robots.txt: {e}")),
        };
        let robots = match robots {
            Ok(r) => Some(r),
            Err(e) => {
                self.report.unreachable_hosts.push(host.clone());
                self.report.unreachable_reasons.push(format!("{host}: {e}"));
                None
            }
        };
        if let Some(r) = &robots {
            if let Some(d) = r.crawl_delay(USER_AGENT_PRODUCT) {
                let d = Duration::from_secs_f64(d.min(60.0));
                self.delay = self.delay.max(d);
            }
        }
        let tdm = if robots.is_some() {
            match self.get_following(&format!("{origin}/.well-known/tdmrep.json")) {
                Ok(f) if f.status == 200 => serde_json::from_slice(&f.body).unwrap_or_default(),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        let ok = robots.is_some();
        self.hosts.insert(host, HostInfo { robots, tdm });
        ok
    }
}

fn make_agent(cfg: &Config) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .user_agent(&cfg.user_agent())
        .redirects(0)
        .timeout_connect(cfg.timeout)
        .timeout_read(cfg.timeout)
        .build()
}

pub(crate) fn header<'a>(
    h: &'a [(String, String)],
    name: &str,
) -> impl Iterator<Item = &'a str> + 'a {
    let name = name.to_string();
    h.iter()
        .filter(move |(k, _)| k.eq_ignore_ascii_case(&name))
        .map(|(_, v)| v.as_str())
}

fn path_and_query(u: &Url) -> String {
    match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_string(),
    }
}

/// Rastrea un sitio y escribe sus WARC en `out`. Reanuda con
/// `HOST.visited` y `HOST.queue` si existen.
pub fn crawl_site(
    site: &Site,
    cfg: &Config,
    out: &Path,
    progress: &dyn Fn(&str),
) -> io::Result<SiteReport> {
    fs::create_dir_all(out)?;
    let stem = host_stem(&site.host);
    let info = warcinfo(cfg, &site.reason);
    let mut w = WarcWriter::new(out, &stem, &info, 1 << 30);
    let mut r = crawl_site_into(site, cfg, Some(out), &mut w, progress)?;
    r.warc_files = w
        .finish()?
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    Ok(r)
}

pub fn host_stem(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn warcinfo(cfg: &Config, description: &str) -> String {
    format!(
        "software: {ua}\r\nformat: WARC File Format 1.1\r\nhttp-header-user-agent: {ua}\r\nrobots: obey\r\ndescription: {description}\r\n",
        ua = cfg.user_agent()
    )
}

/// Como [`crawl_site`], escribiendo en un `WarcWriter` dado. Con `state`,
/// guarda allí `HOST.visited` y `HOST.queue` para reanudar; sin él, no
/// guarda estado (la exploración lleva el suyo por host).
pub fn crawl_site_into(
    site: &Site,
    cfg: &Config,
    state: Option<&Path>,
    w: &mut WarcWriter,
    progress: &dyn Fn(&str),
) -> io::Result<SiteReport> {
    let mut allowed: HashSet<String> = HashSet::new();
    allowed.insert(site.host.to_ascii_lowercase());
    for h in &site.hosts {
        allowed.insert(h.to_ascii_lowercase());
    }
    let mut seeds: Vec<Url> = Vec::new();
    for s in &site.seeds {
        let u = Url::parse(s)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{s}: {e}")))?;
        if let Some(h) = u.host_str() {
            allowed.insert(h.to_ascii_lowercase());
        }
        seeds.push(canon(u));
    }

    let stem = host_stem(&site.host);
    let visited_path = state.map(|d| d.join(format!("{stem}.visited")));
    let queue_path = state.map(|d| d.join(format!("{stem}.queue")));
    let mut seen: HashSet<String> = HashSet::new();
    let mut stored_before = 0usize;
    let mut pdf_retry = 0usize;
    if let Some(vp) = visited_path.as_ref().filter(|p| p.exists()) {
        for line in BufReader::new(fs::File::open(vp)?).lines() {
            let line = line?;
            if let Some(u) = line.strip_prefix("+ ") {
                stored_before += 1;
                seen.insert(u.to_string());
            } else if let Some(u) = line.strip_prefix("- ") {
                // Las versiones anteriores descartaban los PDF por la
                // extensión: esos se vuelven a intentar.
                if u.to_ascii_lowercase()
                    .split(['?', '#'])
                    .next()
                    .is_some_and(|p| p.ends_with(".pdf"))
                {
                    pdf_retry += 1;
                } else {
                    seen.insert(u.to_string());
                }
            }
        }
    }
    let mut queue: VecDeque<(Url, u8)> = VecDeque::new();
    if let Some(qp) = queue_path.as_ref().filter(|p| p.exists()) {
        for line in BufReader::new(fs::File::open(qp)?).lines() {
            if let Ok(u) = Url::parse(line?.trim()) {
                queue.push_back((u, 0));
            }
        }
    }
    // Reanudar sin cola (el proceso se cortó antes de guardarla): se
    // reconstruye con los enlaces de las páginas ya guardadas en los WARC de
    // este sitio, sin volver a pedirlas.
    // También si hay PDF que una versión anterior no pidió: sus enlaces están
    // en las páginas guardadas.
    if (queue.is_empty() || pdf_retry > 0) && stored_before > 0 {
        if let Some(dir) = state {
            for u in links_from_own_warcs(dir, &stem, &allowed, &seen) {
                queue.push_back((u, 0));
            }
        }
    }
    let resumed = !queue.is_empty();
    if !resumed {
        queue.extend(seeds.iter().cloned().map(|u| (u, 0)));
    }
    let mut visited_log: Option<fs::File> = match &visited_path {
        Some(p) => Some(OpenOptions::new().create(true).append(true).open(p)?),
        None => None,
    };

    let mut reservations = crate::tdmtext::Tracker::default();
    let mut legal_first = 0usize;
    let mut legal_seen: HashSet<String> = HashSet::new();
    let agent = make_agent(cfg);
    let mut c = Crawler {
        cfg,
        agent,
        delay: cfg.min_delay,
        last: None,
        hosts: HashMap::new(),
        report: SiteReport {
            host: site.host.clone(),
            reason: site.reason.clone(),
            ..Default::default()
        },
    };

    // Sitemaps: los de robots.txt o /sitemap.xml, con un nivel de índice.
    if site.sitemaps && !resumed {
        let first = seeds[0].clone();
        if c.host_info(&first) {
            let host = first.host_str().unwrap_or_default().to_string();
            let mut maps: Vec<String> = c.hosts[&host]
                .robots
                .as_ref()
                .map(|r| r.sitemaps.clone())
                .unwrap_or_default();
            if maps.is_empty() {
                maps.push(format!(
                    "{}/sitemap.xml",
                    first.origin().ascii_serialization()
                ));
            }
            let mut pending: VecDeque<(String, bool)> =
                maps.into_iter().map(|m| (m, true)).collect();
            let mut found = 0usize;
            let mut maps_read = 0usize;
            while let Some((m, may_nest)) = pending.pop_front() {
                // Como mucho 30 ficheros de sitemap: cada uno es una petición
                // y un índice grande puede tener cientos.
                if found >= site.max_pages * 2 || maps_read >= 30 {
                    break;
                }
                let Ok(mu) = Url::parse(&m) else { continue };
                if !allowed.contains(&mu.host_str().unwrap_or_default().to_ascii_lowercase()) {
                    continue;
                }
                maps_read += 1;
                let Ok(f) = c.get(&m) else { continue };
                if f.status != 200 {
                    continue;
                }
                let xml = if m.ends_with(".gz") {
                    let mut s = String::new();
                    let _ = flate2::read::MultiGzDecoder::new(&f.body[..]).read_to_string(&mut s);
                    s
                } else {
                    String::from_utf8_lossy(&f.body).into_owned()
                };
                let (locs, index) = sitemap_locs(&xml);
                for l in locs {
                    if index {
                        if may_nest {
                            pending.push_back((l, false));
                        }
                    } else if let Ok(u) = Url::parse(&l) {
                        queue.push_back((canon(u), 0));
                        found += 1;
                    }
                }
            }
        }
    }

    let mut stored = stored_before;
    let mut log = |line: String| -> io::Result<()> {
        match visited_log.as_mut() {
            Some(f) => writeln!(f, "{line}"),
            None => Ok(()),
        }
    };

    // Peticiones de páginas (sin robots.txt, tdmrep.json ni sitemaps).
    let mut pages_fetched = 0usize;
    // Semillas y adonde redirigen: un sitio que se ha mudado de dominio
    // (ccma.cat -> 3cat.cat) se sigue en el nuevo.
    let mut seed_keys: HashSet<String> = seeds.iter().map(|s| s.as_str().to_string()).collect();
    while stored < site.max_pages {
        // Un sitio que casi no da páginas útiles (otra lengua, todo
        // reservado, todo errores) se deja pronto: no más de 3 páginas pedidas
        // por página que se podría guardar, y se abandona si las 30 primeras
        // no dan ninguna.
        if pages_fetched >= site.max_pages * 3 + 20
            || (pages_fetched >= 30 && stored == stored_before)
        {
            c.report.gave_up = pages_fetched >= 30 && stored == stored_before;
            break;
        }
        let Some((u, attempt)) = queue.pop_front() else {
            break;
        };
        let key = u.as_str().to_string();
        if attempt == 0 && !seen.insert(key.clone()) {
            continue;
        }
        let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
        if !allowed.contains(&host) {
            c.report.off_site += 1;
            continue;
        }
        if skip_by_extension(&u) {
            c.report.skipped_ext += 1;
            log(format!("- {key}"))?;
            continue;
        }
        if !c.host_info(&u) {
            // No se anota como visitada: al relanzar se vuelve a intentar.
            continue;
        }
        let pq = path_and_query(&u);
        let hi = &c.hosts[&host];
        if !hi.robots.as_ref().unwrap().allowed(USER_AGENT_PRODUCT, &pq) {
            c.report.robots_disallowed += 1;
            log(format!("- {key}"))?;
            continue;
        }
        if tdm_reserved(&hi.tdm, u.path()) {
            c.report.tdm_reserved += 1;
            log(format!("- {key}"))?;
            continue;
        }
        pages_fetched += 1;
        let f = match c.get(&key) {
            Ok(f) => f,
            Err(e) => {
                c.report.http_errors += 1;
                progress(&format!("{key}: {e}"));
                log(format!("- {key}"))?;
                continue;
            }
        };
        *c.report.http_status.entry(f.status).or_default() += 1;
        match f.status {
            200 => {}
            301 | 302 | 303 | 307 | 308 => {
                c.report.redirects += 1;
                if let Some(loc) = header(&f.headers, "location").next() {
                    if let Ok(nu) = u.join(loc) {
                        // Una semilla que redirige a otro host del mismo
                        // dominio (es.x.org -> www.x.org/es) lo añade al sitio.
                        if let Some(nh) = nu.host_str().map(str::to_ascii_lowercase) {
                            if seed_keys.contains(&key) && !denied(&nh) {
                                allowed.insert(nh);
                                seed_keys.insert(canon(nu.clone()).to_string());
                            }
                        }
                        queue.push_front((canon(nu), 0));
                    }
                }
                log(format!("- {key}"))?;
                continue;
            }
            429 | 503 if attempt < 3 => {
                let after = header(&f.headers, "retry-after")
                    .next()
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .map(Duration::from_secs)
                    .unwrap_or(c.delay * 2)
                    .min(Duration::from_secs(300));
                std::thread::sleep(after);
                c.delay = (c.delay * 2).min(Duration::from_secs(60));
                queue.push_front((u, attempt + 1));
                continue;
            }
            _ => {
                c.report.http_errors += 1;
                log(format!("- {key}"))?;
                continue;
            }
        }
        let mime = header(&f.headers, "content-type")
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if mime.starts_with("application/pdf") {
            // Del PDF se guarda solo el texto, en un registro `conversion`.
            if header(&f.headers, "tdm-reservation").any(|v| v.trim() == "1") {
                c.report.tdm_reserved += 1;
                log(format!("- {key}"))?;
                continue;
            }
            if header(&f.headers, "x-robots-tag").any(robots::forbids_ai) {
                c.report.ai_opt_out += 1;
                log(format!("- {key}"))?;
                continue;
            }
            let text = crate::pdf::text(&f.body).unwrap_or_default();
            let lang = match &cfg.lang_filter {
                None => Some(None),
                Some(filter) => match site_lang(judge_text(filter, &text), &site.langs) {
                    LangVerdict::Keep(l) => Some(Some(l)),
                    LangVerdict::TooShort => {
                        c.report.too_short += 1;
                        None
                    }
                    LangVerdict::Other => {
                        c.report.other_lang += 1;
                        None
                    }
                },
            };
            match lang {
                Some(l) if !text.is_empty() => {
                    if let Some(l) = l {
                        *c.report.by_lang.entry(l).or_default() += 1;
                    }
                    let original: String = sha2::Sha256::digest(&f.body)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    w.conversion(
                        &key,
                        &text,
                        &[
                            ("WARC-Auralis-Source", "application/pdf".into()),
                            ("WARC-Auralis-Original-Length", f.body.len().to_string()),
                            ("WARC-Auralis-Original-Digest", format!("sha256:{original}")),
                        ],
                    )?;
                    stored += 1;
                    c.report.stored += 1;
                    c.report.pdfs += 1;
                    log(format!("+ {key}"))?;
                }
                _ => {
                    if text.is_empty() {
                        c.report.pdf_no_text += 1;
                    }
                    log(format!("- {key}"))?;
                }
            }
            continue;
        }
        if !(mime.starts_with("text/html") || mime.starts_with("application/xhtml")) {
            c.report.not_html += 1;
            log(format!("- {key}"))?;
            continue;
        }
        if header(&f.headers, "tdm-reservation").any(|v| v.trim() == "1") {
            c.report.tdm_reserved += 1;
            log(format!("- {key}"))?;
            continue;
        }
        if header(&f.headers, "x-robots-tag").any(robots::forbids_ai) {
            c.report.ai_opt_out += 1;
            log(format!("- {key}"))?;
            continue;
        }
        let html = String::from_utf8_lossy(&f.body);
        // Reserva de TDM escrita en la página (art. 67.3 TRLPI, pie o aviso
        // legal): el sitio entero queda fuera y se deja de pedir.
        let page_text = crate::extract::html(&html).text;
        if reservations.page(&site.host, &key, &page_text) {
            c.report.text_reservation = reservations.reserved.get(&site.host).cloned();
            log(format!("- {key}"))?;
            progress(&format!(
                "{}: reserva de minería de textos y datos; se deja",
                site.host
            ));
            break;
        }
        let keep = match &cfg.lang_filter {
            None => true,
            Some(filter) => match site_lang(judge(filter, &html), &site.langs) {
                LangVerdict::Keep(lang) => {
                    *c.report.by_lang.entry(lang).or_default() += 1;
                    true
                }
                LangVerdict::TooShort => {
                    c.report.too_short += 1;
                    false
                }
                LangVerdict::Other => {
                    // Ni se guarda ni se siguen sus enlaces.
                    c.report.other_lang += 1;
                    log(format!("- {key}"))?;
                    continue;
                }
            },
        };
        if keep {
            // Se guarda el HTML compactado (sin scripts, estilos ni atributos
            // que la extracción no usa): el WARC ocupa la mitad y el texto
            // extraído es el mismo.
            let small = crate::compact::compact_html(&f.body);
            let mut headers: Vec<(String, String)> = f
                .headers
                .iter()
                .filter(|(k, _)| {
                    !["content-length", "transfer-encoding", "content-encoding"]
                        .iter()
                        .any(|h| k.eq_ignore_ascii_case(h))
                })
                .cloned()
                .collect();
            headers.push(("Content-Length".into(), small.len().to_string()));
            let original: String = sha2::Sha256::digest(&f.body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            w.response_with(
                &key,
                f.status,
                &f.reason,
                &headers,
                &small,
                &[
                    ("WARC-Auralis-Compacted", "html".into()),
                    ("WARC-Auralis-Original-Length", f.body.len().to_string()),
                    ("WARC-Auralis-Original-Digest", format!("sha256:{original}")),
                ],
            )?;
            stored += 1;
            c.report.stored += 1;
            log(format!("+ {key}"))?;
            if stored % 25 == 0 {
                progress(&format!("{}: {stored} páginas", site.host));
            }
            // La cola, cada 50 páginas, para no perderla si se corta.
            if stored % 50 == 0 {
                if let Some(qp) = &queue_path {
                    save_queue(qp, &queue, &seen)?;
                }
            }
        } else {
            log(format!("- {key}"))?;
        }
        for l in links(&html, &u) {
            let lh = l.host_str().unwrap_or_default().to_ascii_lowercase();
            if !allowed.contains(&lh) {
                if keep && !lh.is_empty() {
                    *c.report.external_hosts.entry(lh).or_default() += 1;
                }
                continue;
            }
            if !seen.contains(l.as_str()) {
                // El aviso legal y las condiciones, pronto: es donde se
                // escriben las reservas de TDM.
                if legal_first < 5
                    && crate::tdmtext::legal_url(l.as_str())
                    && legal_seen.insert(l.to_string())
                {
                    legal_first += 1;
                    queue.push_front((l, 0));
                } else {
                    queue.push_back((l, 0));
                }
            }
        }
    }

    // Cola pendiente, para reanudar.
    if let Some(qp) = &queue_path {
        save_queue(qp, &queue, &seen)?;
    }
    c.report.queue_left = queue
        .iter()
        .filter(|(u, _)| !seen.contains(u.as_str()))
        .count();
    c.report.stored_total = stored;
    Ok(c.report)
}

/// Guarda la cola sin lo ya visto, de forma atómica (.tmp y renombrar).
fn save_queue(path: &Path, queue: &VecDeque<(Url, u8)>, seen: &HashSet<String>) -> io::Result<()> {
    let tmp = path.with_extension("queue.tmp");
    {
        let mut qf = io::BufWriter::new(fs::File::create(&tmp)?);
        let mut written = HashSet::new();
        for (u, _) in queue {
            if !seen.contains(u.as_str()) && written.insert(u.as_str()) {
                writeln!(qf, "{u}")?;
            }
        }
        qf.flush()?;
    }
    fs::rename(&tmp, path)
}

/// Enlaces del sitio sin visitar, sacados de las páginas guardadas en sus
/// WARC (`STEM-NNNNN.warc.gz`).
fn links_from_own_warcs(
    dir: &Path,
    stem: &str,
    allowed: &HashSet<String>,
    seen: &HashSet<String>,
) -> Vec<Url> {
    let mut out = Vec::new();
    let mut added = HashSet::new();
    let prefix = format!("{stem}-");
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with(&prefix)
                    && n.ends_with(".warc.gz")
                    && n[prefix.len()..].starts_with(|c: char| c.is_ascii_digit())
            })
        })
        .collect();
    files.sort();
    for f in files {
        let Ok(reader) = crate::warc::open(&f) else {
            continue;
        };
        for rec in reader {
            // Un WARC cortado al final: lo leído vale.
            let Ok(rec) = rec else { break };
            if rec.warc_type() != Some("response") {
                continue;
            }
            let (Some(uri), Some(resp)) =
                (rec.target_uri(), crate::http::Response::parse(&rec.body))
            else {
                continue;
            };
            let Ok(base) = Url::parse(uri) else { continue };
            let html = crate::extract::decode(resp.body, resp.charset().as_deref());
            for l in links(&html, &base) {
                let h = l.host_str().unwrap_or_default().to_ascii_lowercase();
                if allowed.contains(&h) && !seen.contains(l.as_str()) && added.insert(l.to_string())
                {
                    out.push(l);
                }
            }
        }
    }
    out
}

/// Rastrea varios sitios, uno por hilo y como mucho `jobs` a la vez.
pub fn crawl_sites(
    sites: &[Site],
    cfg: &Config,
    out: &Path,
    jobs: usize,
    progress: &(dyn Fn(&str) + Sync),
) -> Vec<Result<SiteReport, String>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Result<SiteReport, String>)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1).min(sites.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(site) = sites.get(i) else { break };
                let r =
                    crawl_site(site, cfg, out, progress).map_err(|e| format!("{}: {e}", site.host));
                results.lock().unwrap().push((i, r));
            });
        }
    });
    let mut r = results.into_inner().unwrap();
    r.sort_by_key(|(i, _)| *i);
    r.into_iter().map(|(_, r)| r).collect()
}

/// Hosts que nunca se rastrean, aunque aparezcan enlazados: Wikimedia (se
/// usan sus volcados), redes sociales y servicios con todo detrás de
/// registro, buscadores, tiendas, acortadores y alojamiento de código o
/// ficheros. Se comparan como sufijo de dominio.
pub const DENY: &[&str] = &[
    "wikipedia.org",
    "wikimedia.org",
    "wiktionary.org",
    "wikisource.org",
    "wikibooks.org",
    "wikiquote.org",
    "wikinews.org",
    "wikiversity.org",
    "wikivoyage.org",
    "wikidata.org",
    "mediawiki.org",
    "facebook.com",
    "fb.com",
    "instagram.com",
    "twitter.com",
    "x.com",
    "t.co",
    "linkedin.com",
    "tiktok.com",
    "youtube.com",
    "youtu.be",
    "pinterest.com",
    "pinterest.es",
    "reddit.com",
    "threads.net",
    "bsky.app",
    "whatsapp.com",
    "t.me",
    "telegram.org",
    "discord.com",
    "discord.gg",
    "snapchat.com",
    "tumblr.com",
    "flickr.com",
    "vimeo.com",
    "twitch.tv",
    "spotify.com",
    "soundcloud.com",
    "google.com",
    "google.es",
    "goo.gl",
    "g.co",
    "bing.com",
    "yahoo.com",
    "duckduckgo.com",
    "baidu.com",
    "yandex.ru",
    "amazon.com",
    "amazon.es",
    "amzn.to",
    "aliexpress.com",
    "ebay.com",
    "ebay.es",
    "apple.com",
    "microsoft.com",
    "live.com",
    "office.com",
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "archive.org",
    "bit.ly",
    "tinyurl.com",
    "ow.ly",
    "buff.ly",
    "dropbox.com",
    "issuu.com",
    "scribd.com",
    "academia.edu",
    "researchgate.net",
    "doubleclick.net",
    "googletagmanager.com",
    "cloudflare.com",
    "wa.me",
    "paypal.com",
    "change.org",
    "patreon.com",
    "medium.com",
    "substack.com",
    "blogspot.com",
    "wordpress.com",
];

/// Partes de nombre de sitios de piratería conocidos: el host no se
/// rastrea si contiene alguna.
pub const PIRACY: &[&str] = &[
    "libgen",
    "sci-hub",
    "scihub",
    "z-lib",
    "zlibrary",
    "annas-archive",
    "pirate",
    "1337x",
    "rutracker",
    "torrent",
    "lectulandia",
    "epublibre",
    "bookfi",
    "pdfdrive",
];

/// Subdominios de administración o acceso, que no tienen texto público.
pub const PRIVATE_PREFIXES: &[&str] = &[
    "admin.",
    "login.",
    "accounts.",
    "account.",
    "auth.",
    "sso.",
    "intranet.",
    "webmail.",
    "mail.",
    "correo.",
    "cpanel.",
    "panel.",
    "backoffice.",
    "cms.",
    "secure.",
    "vpn.",
];

pub fn denied(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if PRIVATE_PREFIXES.iter().any(|p| h.starts_with(p)) {
        return true;
    }
    if PIRACY.iter().any(|p| h.contains(p)) {
        return true;
    }
    // Dominios reservados (RFC 2606, 6761, 6762) y de Tor.
    [
        ".onion",
        ".example",
        ".invalid",
        ".test",
        ".localhost",
        ".local",
        ".internal",
    ]
    .iter()
    .any(|t| h.ends_with(t))
        || h.parse::<std::net::IpAddr>().is_ok()
        || !h.contains('.')
        || DENY
            .iter()
            .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

/// Dominio «registrable» aproximado, para no explorar cientos de
/// subdominios de un mismo sitio: las dos últimas etiquetas, o tres tras un
/// segundo nivel genérico (`gob.es`, `com.br`, `co.uk`…).
pub fn base_domain(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    let l: Vec<&str> = h.split('.').filter(|s| !s.is_empty()).collect();
    if l.len() <= 2 {
        return l.join(".");
    }
    let sld = l[l.len() - 2];
    let generic = matches!(
        sld,
        "com"
            | "org"
            | "net"
            | "gob"
            | "gov"
            | "edu"
            | "co"
            | "ac"
            | "gouv"
            | "nom"
            | "mil"
            | "int"
    ) && l[l.len() - 1].len() == 2;
    let n = if generic { 3 } else { 2 };
    l[l.len() - n..].join(".")
}

/// Opciones de la exploración: rastrear los sitios de la lista y, desde lo
/// que se guarda de ellos, ir descubriendo sitios nuevos.
#[derive(Debug, Clone)]
pub struct ExploreOpts {
    /// Sitios como mucho en total, de la lista y descubiertos.
    pub max_sites: usize,
    /// Páginas como mucho de cada sitio descubierto.
    pub discovered_pages: usize,
    /// Veces que tiene que estar enlazado un host desde páginas guardadas de
    /// un sitio para entrar.
    pub min_links: u32,
    /// Hosts como mucho de un mismo dominio entre los descubiertos.
    pub per_domain: usize,
    /// Sitios a la vez (cada uno va a su ritmo, una petición cada vez).
    pub jobs: usize,
    /// Lenguas que se guardan de los sitios descubiertos (vacío: todas las
    /// del filtro). Un descubierto que no da ninguna se abandona pronto.
    pub discover_langs: Vec<String>,
}

impl Default for ExploreOpts {
    fn default() -> Self {
        Self {
            max_sites: 2000,
            discovered_pages: 300,
            min_links: 2,
            per_domain: 3,
            jobs: 16,
            discover_langs: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ExploreSummary {
    pub sites_done: usize,
    pub sites_known: usize,
    pub pages_stored: u64,
}

struct ExploreState {
    queue: VecDeque<Site>,
    known: HashSet<String>,
    per_domain: HashMap<String, usize>,
    active: usize,
    summary: ExploreSummary,
    sites_log: fs::File,
    report_log: fs::File,
}

/// ¿Se vuelve a intentar un sitio terminado? Sí si no se pudo leer su
/// robots.txt, o si lo dejó una versión anterior (`.fin` vacío u `ok 0`) sin
/// guardar ninguna página.
fn retry_site(mark: &str, visited: &Path) -> Retry {
    let mark = mark.trim();
    let stored = fs::read_to_string(visited)
        .map(|v| v.lines().any(|l| l.starts_with("+ ")))
        .unwrap_or(false);
    match mark {
        "sin-acceso" => Retry::FromScratch,
        // Versiones anteriores: un sitio cortado a medias y reanudado sin
        // cola acababa enseguida con «vacío» u «ok 0» aunque tuviera páginas.
        "vacío" | "ok 0" | "" if stored => Retry::Resume,
        "ok 0" | "" => Retry::FromScratch,
        _ => Retry::No,
    }
}

/// Hosts enlazados desde las páginas guardadas en `out`, con cuántos sitios
/// distintos los enlazan y cuántos enlaces, de más a menos. Se guarda en
/// `candidatos.tsv` y la siguiente vez se lee de ahí.
pub fn harvest_candidates(out: &Path, jobs: usize) -> io::Result<Vec<(String, u32, u32)>> {
    let cache = out.join("candidatos.tsv");
    if let Ok(t) = fs::read_to_string(&cache) {
        let v: Vec<(String, u32, u32)> = t
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                Some((
                    f.next()?.to_string(),
                    f.next()?.parse().ok()?,
                    f.next()?.parse().ok()?,
                ))
            })
            .collect();
        if !v.is_empty() {
            return Ok(v);
        }
    }
    let files = warc_files(out)?;
    let next = std::sync::atomic::AtomicUsize::new(0);
    // host enlazado -> (sitios que lo enlazan, enlaces)
    let total: std::sync::Mutex<HashMap<String, (HashSet<String>, u32)>> = Default::default();
    std::thread::scope(|sc| {
        for _ in 0..jobs {
            sc.spawn(|| {
                let mut local: HashMap<String, (HashSet<String>, u32)> = HashMap::new();
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(f) = files.get(i) else { break };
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
                        let Ok(base) = Url::parse(uri) else { continue };
                        let from = base.host_str().unwrap_or_default().to_ascii_lowercase();
                        let from_d = base_domain(&from);
                        let html = crate::extract::decode(resp.body, resp.charset().as_deref());
                        for l in links(&html, &base) {
                            let h = l.host_str().unwrap_or_default().to_ascii_lowercase();
                            if h.is_empty() || base_domain(&h) == from_d {
                                continue;
                            }
                            let e = local.entry(h).or_default();
                            e.0.insert(from.clone());
                            e.1 += 1;
                        }
                    }
                }
                let mut t = total.lock().unwrap();
                for (h, (src, n)) in local {
                    let e = t.entry(h).or_default();
                    e.0.extend(src);
                    e.1 += n;
                }
            });
        }
    });
    let mut v: Vec<(String, u32, u32)> = total
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(h, (src, n))| (h, src.len() as u32, n))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    let mut w = io::BufWriter::new(fs::File::create(&cache)?);
    for (h, s, n) in &v {
        writeln!(w, "{h}\t{s}\t{n}")?;
    }
    w.flush()?;
    Ok(v)
}

/// ¿Tiene el sitio alguna semilla que no se haya visitado nunca?
fn has_new_seeds(site: &Site, visited: &Path) -> bool {
    let seen: HashSet<String> = fs::read_to_string(visited)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.get(2..).map(str::to_string))
        .collect();
    site.seeds.iter().any(|u| {
        Url::parse(u)
            .map(|u| !seen.contains(canon(u).as_str()))
            .unwrap_or(false)
    })
}

#[derive(PartialEq)]
enum Retry {
    No,
    Resume,
    FromScratch,
}

fn site_line(s: &Site) -> String {
    let clean = |x: &str| x.replace(['\t', '\n', '\r'], " ");
    let mut line = format!(
        "{}\t{}\t{}\t{}",
        s.host,
        s.max_pages,
        s.seeds.first().map(String::as_str).unwrap_or(""),
        clean(&s.reason)
    );
    if !s.langs.is_empty() {
        line.push('\t');
        line.push_str(&s.langs.join(","));
    }
    line
}

fn parse_site_line(line: &str) -> Option<Site> {
    let mut f = line.splitn(5, '\t');
    let host = f.next()?.to_string();
    let max_pages = f.next()?.parse().ok()?;
    let seed = f.next()?.to_string();
    let reason = f.next()?.to_string();
    let langs: Vec<String> = f
        .next()
        .map(|l| {
            l.split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(Site {
        host,
        seeds: vec![seed],
        hosts: Vec::new(),
        max_pages,
        reason,
        owner: String::new(),
        sitemaps: true,
        langs,
    })
}

/// Rastrea `seeds` y los sitios que va descubriendo, hasta
/// `opts.max_sites`. Todo queda en `out` y se reanuda al relanzar:
/// `sitios.tsv` (los sitios conocidos, por orden), `HOST.fin` (terminados),
/// `HOST.visited` y `HOST.queue` (el estado de cada uno) e `informe.jsonl`
/// (una línea por sitio terminado).
pub fn explore(
    seeds: &[Site],
    cfg: &Config,
    out: &Path,
    opts: &ExploreOpts,
    progress: &(dyn Fn(&str) + Sync),
) -> io::Result<ExploreSummary> {
    use std::sync::{Condvar, Mutex};
    fs::create_dir_all(out)?;
    let sites_path = out.join("sitios.tsv");
    let mut known_sites: Vec<Site> = Vec::new();
    if sites_path.exists() {
        for line in BufReader::new(fs::File::open(&sites_path)?).lines() {
            if let Some(s) = parse_site_line(&line?) {
                known_sites.push(s);
            }
        }
    }
    let mut sites_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&sites_path)?;
    let report_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(out.join("informe.jsonl"))?;
    // Los sitios de la lista que aún no estaban (la lista puede crecer).
    let mut known: HashSet<String> = known_sites.iter().map(|s| s.host.clone()).collect();
    let mut seed_hosts: HashMap<String, Site> = HashMap::new();
    for s in seeds {
        seed_hosts.insert(s.host.clone(), s.clone());
        if known.insert(s.host.clone()) {
            writeln!(sites_log, "{}", site_line(s))?;
            known_sites.push(s.clone());
        }
    }
    let mut st = ExploreState {
        queue: VecDeque::new(),
        known,
        per_domain: HashMap::new(),
        active: 0,
        summary: ExploreSummary::default(),
        sites_log,
        report_log,
    };
    for s in known_sites {
        // La lista manda sobre lo guardado (semillas, hosts, límites).
        let s = seed_hosts.get(&s.host).cloned().unwrap_or(s);
        if !seed_hosts.contains_key(&s.host) {
            *st.per_domain.entry(base_domain(&s.host)).or_default() += 1;
        }
        let stem = host_stem(&s.host);
        let fin = out.join(format!("{stem}.fin"));
        let mark = fs::read_to_string(&fin).unwrap_or_default();
        // Un sitio con reserva de TDM no se vuelve a pedir nunca.
        if mark.trim() == "reserva-tdm" {
            st.summary.sites_done += 1;
            continue;
        }
        match fs::read_to_string(&fin).map(|m| retry_site(&m, &out.join(format!("{stem}.visited"))))
        {
            Ok(Retry::FromScratch) => {
                // Sin acceso la otra vez: se vuelve a intentar desde cero.
                let _ = fs::remove_file(&fin);
                let _ = fs::write(out.join(format!("{stem}.visited")), "");
                let _ = fs::write(out.join(format!("{stem}.queue")), "");
                st.queue.push_back(s);
            }
            Ok(Retry::Resume) => {
                let _ = fs::remove_file(&fin);
                st.queue.push_back(s);
            }
            // Un sitio de la lista con semillas nuevas (la lista ha cambiado)
            // se reanuda para pedirlas.
            Ok(Retry::No)
                if seed_hosts.contains_key(&s.host)
                    && has_new_seeds(&s, &out.join(format!("{stem}.visited"))) =>
            {
                let _ = fs::remove_file(&fin);
                st.queue.push_back(s);
            }
            // Un sitio de la lista terminado antes de leer PDF, sin llegar a su
            // tope: se reanuda para pedir los PDF que enlazaban sus páginas.
            Ok(Retry::No)
                if seed_hosts.contains_key(&s.host)
                    && !mark.contains("pdf")
                    && mark
                        .trim()
                        .strip_prefix("ok ")
                        .and_then(|n| n.trim().parse::<usize>().ok())
                        .is_some_and(|n| n < s.max_pages) =>
            {
                let _ = fs::remove_file(&fin);
                st.queue.push_back(s);
            }
            Ok(Retry::No) => st.summary.sites_done += 1,
            Err(_) => st.queue.push_back(s),
        }
    }
    // Los sitios de la lista van antes que los descubiertos, también los que
    // se añaden a la lista con un rastreo ya empezado.
    let (mut listed, discovered): (VecDeque<Site>, VecDeque<Site>) = std::mem::take(&mut st.queue)
        .into_iter()
        .partition(|s| seed_hosts.contains_key(&s.host));
    listed.extend(discovered);
    st.queue = listed;
    st.summary.sites_known = st.known.len();
    progress(&format!(
        "exploración: {} sitios conocidos, {} terminados, {} pendientes",
        st.summary.sites_known,
        st.summary.sites_done,
        st.queue.len()
    ));

    // Sin nada que hacer y con sitio para más: candidatos nuevos sacados de
    // los enlaces de todo lo ya guardado (los sitios terminados ya no
    // descubren nada al no volver a rastrearse).
    if st.queue.is_empty() && st.known.len() < opts.max_sites {
        progress("buscando sitios nuevos en los enlaces de lo ya guardado…");
        let cands = harvest_candidates(out, opts.jobs.max(1))?;
        let mut added = 0usize;
        for (h, sources, links) in cands {
            if st.known.len() >= opts.max_sites {
                break;
            }
            if sources < 2 || denied(&h) || st.known.contains(&h) {
                continue;
            }
            let d = base_domain(&h);
            if st.per_domain.get(&d).copied().unwrap_or(0) >= opts.per_domain {
                continue;
            }
            let new = Site {
                host: h.clone(),
                seeds: vec![format!("https://{h}/")],
                hosts: Vec::new(),
                max_pages: opts.discovered_pages,
                reason: format!("descubierto: enlazado desde {sources} sitios ({links} enlaces)"),
                owner: String::new(),
                sitemaps: true,
                langs: opts.discover_langs.clone(),
            };
            writeln!(st.sites_log, "{}", site_line(&new))?;
            st.known.insert(h);
            *st.per_domain.entry(d).or_default() += 1;
            st.queue.push_back(new);
            added += 1;
        }
        st.summary.sites_known = st.known.len();
        progress(&format!(
            "{added} sitios nuevos de los enlaces ya guardados"
        ));
    }
    let state = Mutex::new(st);
    let cv = Condvar::new();
    let first_err: Mutex<Option<io::Error>> = Mutex::new(None);
    let finished = std::sync::atomic::AtomicBool::new(false);
    let started = Instant::now();
    let pages_at_start = status::count_pages(out);
    std::thread::scope(|scope| {
        // estado.txt cada minuto, para mirar cómo va sin parar nada.
        scope.spawn(|| {
            let mut last = Instant::now() - Duration::from_secs(3600);
            while !finished.load(std::sync::atomic::Ordering::Relaxed) {
                if last.elapsed() >= Duration::from_secs(60) {
                    let active = state
                        .lock()
                        .map(|g| (g.active, g.queue.len()))
                        .unwrap_or((0, 0));
                    let _ = status::write(out, started, pages_at_start, active.0, active.1);
                    last = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let mut workers = Vec::new();
        for _ in 0..opts.jobs.max(1) {
            workers.push(scope.spawn(|| loop {
                let site = {
                    let mut g = state.lock().unwrap();
                    loop {
                        if let Some(s) = g.queue.pop_front() {
                            g.active += 1;
                            break Some(s);
                        }
                        if g.active == 0 {
                            break None;
                        }
                        g = cv.wait(g).unwrap();
                    }
                };
                let Some(site) = site else {
                    cv.notify_all();
                    break;
                };
                let result = crawl_site(&site, cfg, out, &|m: &str| progress(m));
                let mut g = state.lock().unwrap();
                g.active -= 1;
                match result {
                    Ok(r) => {
                        if let Some(res) = &r.text_reservation {
                            if let Ok(mut f) = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(out.join("reservas.tsv"))
                            {
                                let _ = writeln!(f, "{}", crate::tdmtext::tsv_line(&site.host, res));
                            }
                        }
                        let mark = if r.text_reservation.is_some() {
                            // No se vuelve a intentar.
                            "reserva-tdm".to_string()
                        } else if r.stored_total == 0 && !r.unreachable_hosts.is_empty() {
                            "sin-acceso".to_string()
                        } else if r.stored_total == 0 {
                            // Con «ok 0» lo dejaba una versión anterior, que
                            // contaba los sitemaps al decidir abandonar: esos
                            // se reintentan una vez; «vacío» ya no.
                            "vacío pdf".to_string()
                        } else {
                            // «pdf»: terminado con una versión que lee PDF.
                            format!("ok {} pdf", r.stored_total)
                        };
                        let _ = fs::write(out.join(format!("{}.fin", host_stem(&site.host))), mark);
                        g.summary.sites_done += 1;
                        g.summary.pages_stored += r.stored;
                        if let Ok(line) = serde_json::to_string(&r) {
                            let _ = writeln!(g.report_log, "{line}");
                        }
                        // Sitios nuevos: los más enlazados primero.
                        let mut ext: Vec<(&String, &u32)> = r
                            .external_hosts
                            .iter()
                            .filter(|(_, n)| **n >= opts.min_links)
                            .collect();
                        ext.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                        let mut added = 0;
                        for (h, n) in ext {
                            if g.known.len() >= opts.max_sites {
                                break;
                            }
                            if denied(h) || g.known.contains(h.as_str()) {
                                continue;
                            }
                            let d = base_domain(h);
                            if g.per_domain.get(&d).copied().unwrap_or(0) >= opts.per_domain {
                                continue;
                            }
                            let new = Site {
                                host: h.clone(),
                                seeds: vec![format!("https://{h}/")],
                                hosts: Vec::new(),
                                max_pages: opts.discovered_pages,
                                reason: format!("descubierto: {n} enlaces desde {}", site.host),
                                owner: String::new(),
                                sitemaps: true,
                                langs: opts.discover_langs.clone(),
                            };
                            let line = site_line(&new);
                            if writeln!(g.sites_log, "{line}").is_err() {
                                break;
                            }
                            g.known.insert(h.clone());
                            *g.per_domain.entry(d).or_default() += 1;
                            g.queue.push_back(new);
                            added += 1;
                        }
                        g.summary.sites_known = g.known.len();
                        progress(&format!(
                            "terminado {}: {} páginas; {} sitios nuevos; van {} de {} sitios, {} páginas",
                            site.host,
                            r.stored,
                            added,
                            g.summary.sites_done,
                            g.summary.sites_known,
                            g.summary.pages_stored
                        ));
                    }
                    Err(e) => {
                        progress(&format!("error en {}: {e}", site.host));
                        // Un error de disco para toda la exploración.
                        if matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::PermissionDenied) {
                            g.queue.clear();
                            first_err.lock().unwrap().get_or_insert(e);
                        } else {
                            let _ = fs::write(out.join(format!("{}.fin", host_stem(&site.host))), "error");
                            g.summary.sites_done += 1;
                        }
                    }
                }
                drop(g);
                cv.notify_all();
            }));
        }
        for w in workers {
            let _ = w.join();
        }
        finished.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let _ = status::write(out, started, pages_at_start, 0, 0);
    if let Some(e) = first_err.into_inner().unwrap() {
        return Err(e);
    }
    Ok(state.into_inner().unwrap().summary)
}

/// Ruta de los WARC de un directorio de rastreo, para `batch`.
pub fn warc_files(out: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(out)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".warc.gz"))
        .collect();
    v.sort();
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_links() {
        let base = Url::parse("https://e.es/dir/pag.html").unwrap();
        let html = r##"<a href="/a">A</a> <A HREF='b.html#x'>B</A> <a href=c>C</a>
            <a rel="nofollow" href="/no">no</a> <a href="#top">t</a>
            <a href="mailto:x@e.es">m</a> <a href="https://otro.example/z">z</a>
            <abbr href="/no2">x</abbr> <a href="/q?x=1&amp;y=2">q</a>"##;
        let l: Vec<String> = links(html, &base)
            .into_iter()
            .map(|u| u.to_string())
            .collect();
        assert_eq!(
            l,
            [
                "https://e.es/a",
                "https://e.es/dir/b.html",
                "https://e.es/dir/c",
                "https://otro.example/z",
                "https://e.es/q?x=1&y=2"
            ]
        );
        let nf = r#"<meta name="robots" content="noindex, nofollow"><a href="/a">a</a>"#;
        assert!(links(nf, &base).is_empty());
    }

    #[test]
    fn sitemap_parsing() {
        let (l, idx) = sitemap_locs("<urlset><url><loc> https://e.es/a </loc></url><url><loc><![CDATA[https://e.es/b?x=1&amp;y]]></loc></url></urlset>");
        assert_eq!((l.len(), idx), (2, false));
        assert_eq!(l[1], "https://e.es/b?x=1&y");
        assert!(
            sitemap_locs(
                "<sitemapindex><sitemap><loc>https://e.es/s1.xml</loc></sitemap></sitemapindex>"
            )
            .1
        );
    }

    #[test]
    fn tdmrep_first_match_wins() {
        let rules: Vec<TdmRule> = serde_json::from_str(
            r#"[{"location":"/libre/*","tdm-reservation":0},{"location":"/*","tdm-reservation":1,"tdm-policy":"https://e.es/p.json"}]"#,
        )
        .unwrap();
        assert!(!tdm_reserved(&rules, "/libre/x"));
        assert!(tdm_reserved(&rules, "/otra"));
        assert!(!tdm_reserved(&[], "/x"));
    }

    #[test]
    fn extensions() {
        assert!(skip_by_extension(
            &Url::parse("https://e.es/a/foto.JPG").unwrap()
        ));
        assert!(!skip_by_extension(
            &Url::parse("https://e.es/a/pagina").unwrap()
        ));
        assert!(!skip_by_extension(
            &Url::parse("https://e.es/v1.2/").unwrap()
        ));
    }

    #[test]
    fn site_list() {
        let d = std::env::temp_dir().join(format!("ac-sites-{}.toml", std::process::id()));
        fs::write(
            &d,
            "[[site]]\nhost = \"e.es\"\nseeds = [\"https://e.es/\"]\nreason = \"prueba\"\n",
        )
        .unwrap();
        let s = load_sites(&d).unwrap();
        assert_eq!((s[0].max_pages, s[0].sitemaps), (1000, true));
        fs::write(
            &d,
            "[[site]]\nhost = \"e.es\"\nseeds = [\"https://e.es/\"]\nreason = \"\"\n",
        )
        .unwrap();
        assert!(load_sites(&d).is_err());
        fs::remove_file(&d).unwrap();
    }
}
