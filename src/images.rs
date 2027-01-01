//! Descarga de las imágenes de los pares imagen-texto (`pairs`), para C4.
//!
//! Con las mismas reglas que el rastreo: robots.txt y TDMRep del host de la
//! imagen, `X-Robots-Tag` con `noai`/`noimageai` y `tdm-reservation` en la
//! respuesta, 1 s como mínimo entre peticiones a un mismo host, user-agent
//! identificable. Cada host va a su ritmo y varios a la vez.
//!
//! Cada imagen se decodifica, se descarta si es pequeña (menos de 128 px de
//! lado) o muy alargada, se reduce a 384 px de lado mayor como mucho y se
//! guarda en JPEG. Sale en formato WebDataset: ficheros `HOST-NNNNN.tar` con
//! `CLAVE.jpg` y `CLAVE.json` por muestra (texto, página, URL, lengua,
//! licencia declarada por la página, por la cabecera `Link` o en los
//! metadatos XMP de la imagen, tamaño y sha256 del original).
//!
//! Reanudable: `HOST.hechas` anota cada URL ya intentada.

use crate::crawl::{denied, header, host_stem, Config, Crawler};
use crate::pairs::forbids_image_ai;
use serde::Deserialize;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use url::Url;

#[derive(Debug, Clone)]
pub struct ImageConfig {
    pub max_side: u32,
    pub min_side: u32,
    pub quality: u8,
    /// Imágenes como mucho por host.
    pub max_per_host: usize,
    /// Hosts a la vez.
    pub jobs: usize,
    /// Páginas de estos hosts no (sitios con reserva de TDM): sus pares se
    /// saltan.
    pub exclude_pages: HashSet<String>,
}

impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            max_side: 384,
            min_side: 128,
            quality: 80,
            max_per_host: 3000,
            jobs: 48,
            exclude_pages: HashSet::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Report {
    pub hosts: u64,
    pub tried: u64,
    pub saved: u64,
    pub bytes: u64,
    pub skipped_robots: u64,
    pub skipped_tdm_noai: u64,
    pub unreachable: u64,
    pub http_errors: u64,
    pub not_image: u64,
    pub undecodable: u64,
    pub too_small: u64,
    pub duplicate: u64,
    pub with_license: u64,
}

impl Report {
    fn add(&mut self, o: &Report) {
        self.hosts += o.hosts;
        self.tried += o.tried;
        self.saved += o.saved;
        self.bytes += o.bytes;
        self.skipped_robots += o.skipped_robots;
        self.skipped_tdm_noai += o.skipped_tdm_noai;
        self.unreachable += o.unreachable;
        self.http_errors += o.http_errors;
        self.not_image += o.not_image;
        self.undecodable += o.undecodable;
        self.too_small += o.too_small;
        self.duplicate += o.duplicate;
        self.with_license += o.with_license;
    }
}

/// Un par leído del fichero de `pairs`.
#[derive(Debug, Clone, Deserialize)]
pub struct Pair {
    pub image_url: String,
    pub caption: String,
    pub source: String,
    pub page_url: String,
    #[serde(default)]
    pub page_license: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
}

#[derive(Serialize)]
struct Meta<'a> {
    caption: &'a str,
    lang: Option<&'a str>,
    source: &'a str,
    image_url: &'a str,
    page_url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    license_from: Option<&'static str>,
    width: u32,
    height: u32,
    original_width: u32,
    original_height: u32,
    original_bytes: usize,
    original_sha256: String,
    fetched: String,
}

/// Licencia en los metadatos XMP de la imagen (Creative Commons o dominio
/// público), si la declara.
pub fn xmp_license(bytes: &[u8]) -> Option<String> {
    let hay = bytes;
    for pat in [
        &b"creativecommons.org/licenses/"[..],
        b"creativecommons.org/publicdomain/",
    ] {
        if let Some(i) = hay.windows(pat.len()).position(|w| w == pat) {
            let start = hay[..i]
                .iter()
                .rposition(|&c| c == b'"' || c == b'\'' || c == b'>' || c == b' ')
                .map_or(i, |p| p + 1);
            let end = hay[i..]
                .iter()
                .position(|&c| c == b'"' || c == b'\'' || c == b'<' || c.is_ascii_whitespace())
                .map_or(hay.len(), |p| i + p);
            let s = String::from_utf8_lossy(&hay[start..end]).to_string();
            let s = if s.starts_with("http") {
                s
            } else {
                format!("https://{s}")
            };
            return Some(s);
        }
    }
    None
}

/// Licencia de la cabecera `Link: <...>; rel="license"`.
fn link_license(headers: &[(String, String)]) -> Option<String> {
    for v in header(headers, "link") {
        for part in v.split(',') {
            if part.to_ascii_lowercase().contains("rel=\"license\"")
                || part.to_ascii_lowercase().contains("rel=license")
            {
                let s = part.trim();
                if let (Some(a), Some(b)) = (s.find('<'), s.find('>')) {
                    if a < b {
                        return Some(s[a + 1..b].to_string());
                    }
                }
            }
        }
    }
    None
}

/// Reduce y vuelve a codificar en JPEG. `None` si no se puede decodificar,
/// `Some(Err(..))` si es demasiado pequeña o alargada.
/// JPEG reducido, su ancho y alto, y el ancho y alto originales.
type Shrunk = (Vec<u8>, u32, u32, u32, u32);

fn shrink(bytes: &[u8], cfg: &ImageConfig) -> Option<Result<Shrunk, ()>> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w.min(h) < cfg.min_side || w.max(h) > 6 * w.min(h) {
        return Some(Err(()));
    }
    let img = if w.max(h) > cfg.max_side {
        img.resize(
            cfg.max_side,
            cfg.max_side,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, cfg.quality);
    enc.encode_image(&rgb).ok()?;
    Some(Ok((out, rgb.width(), rgb.height(), w, h)))
}

fn key(url: &str) -> String {
    Sha256::digest(url.as_bytes())
        .iter()
        .take(10)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Lee los pares y los agrupa por host de la imagen, con el tope por host.
pub fn load_pairs(path: &Path, max_per_host: usize) -> io::Result<BTreeMap<String, Vec<Pair>>> {
    load_pairs_excluding(path, max_per_host, &HashSet::new())
}

/// Como [`load_pairs`], sin los pares de páginas de los hosts de `exclude`.
pub fn load_pairs_excluding(
    path: &Path,
    max_per_host: usize,
    exclude: &HashSet<String>,
) -> io::Result<BTreeMap<String, Vec<Pair>>> {
    let f = fs::File::open(path)?;
    let r: Box<dyn Read> = if path.to_string_lossy().ends_with(".gz") {
        Box::new(flate2::read::MultiGzDecoder::new(f))
    } else {
        Box::new(f)
    };
    let mut by_host: BTreeMap<String, Vec<Pair>> = BTreeMap::new();
    for line in BufReader::new(r).lines() {
        let line = line?;
        let Ok(p) = serde_json::from_str::<Pair>(&line) else {
            continue;
        };
        let Some(h) = Url::parse(&p.image_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        else {
            continue;
        };
        if denied(&h) {
            continue;
        }
        if !exclude.is_empty() {
            let ph = Url::parse(&p.page_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                .unwrap_or_default();
            if exclude.contains(&ph) {
                continue;
            }
        }
        let v = by_host.entry(h).or_default();
        if v.len() < max_per_host {
            v.push(p);
        }
    }
    Ok(by_host)
}

struct TarOut {
    dir: PathBuf,
    stem: String,
    builder: Option<tar::Builder<fs::File>>,
    count: usize,
}

impl TarOut {
    fn add(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        if self.builder.is_none() {
            let mut i = 0;
            let path = loop {
                let p = self.dir.join(format!("{}-{i:05}.tar", self.stem));
                if !p.exists() {
                    break p;
                }
                i += 1;
            };
            self.builder = Some(tar::Builder::new(fs::File::create(path)?));
        }
        let b = self.builder.as_mut().unwrap();
        let mut h = tar::Header::new_ustar();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(0);
        h.set_cksum();
        b.append_data(&mut h, name, data)?;
        self.count += 1;
        Ok(())
    }

    fn finish(self) -> io::Result<()> {
        if let Some(b) = self.builder {
            b.into_inner()?.flush()?;
        }
        Ok(())
    }
}

/// Descarga las imágenes de un host.
pub(crate) fn host_images(
    host: &str,
    pairs: &[Pair],
    cfg: &Config,
    icfg: &ImageConfig,
    out: &Path,
    seen_digests: &Mutex<HashSet<[u8; 16]>>,
) -> io::Result<Report> {
    let mut r = Report {
        hosts: 1,
        ..Default::default()
    };
    let stem = host_stem(host);
    let done_path = out.join(format!("{stem}.hechas"));
    let done: HashSet<String> = fs::read_to_string(&done_path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let todo: Vec<&Pair> = pairs
        .iter()
        .filter(|p| !done.contains(&p.image_url))
        .collect();
    if todo.is_empty() {
        return Ok(r);
    }
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&done_path)?;
    let mut c = Crawler::new(cfg, host, "imágenes de pares imagen-texto");
    let mut tar = TarOut {
        dir: out.to_path_buf(),
        stem: stem.clone(),
        builder: None,
        count: 0,
    };
    let mut unreachable = false;
    for p in todo {
        let Ok(u) = Url::parse(&p.image_url) else {
            continue;
        };
        if unreachable {
            r.unreachable += 1;
            continue;
        }
        r.tried += 1;
        match c.permits(&u) {
            Ok(()) => {}
            Err("sin acceso") => {
                // Sin robots.txt legible no se pide nada más a este host, y
                // no se anota: se reintenta en la próxima tanda.
                unreachable = true;
                r.unreachable += 1;
                continue;
            }
            Err("tdm") => {
                r.skipped_tdm_noai += 1;
                writeln!(log, "{}", p.image_url)?;
                continue;
            }
            Err(_) => {
                r.skipped_robots += 1;
                writeln!(log, "{}", p.image_url)?;
                continue;
            }
        }
        let f = match c.get(u.as_str()) {
            Ok(f) => f,
            Err(_) => {
                r.http_errors += 1;
                continue;
            }
        };
        // 429 y 5xx son pasajeros: no se anotan y se reintentan al relanzar.
        if f.status == 429 || f.status >= 500 {
            r.http_errors += 1;
            continue;
        }
        writeln!(log, "{}", p.image_url)?;
        if f.status != 200 {
            r.http_errors += 1;
            continue;
        }
        if header(&f.headers, "x-robots-tag").any(forbids_image_ai)
            || header(&f.headers, "tdm-reservation").any(|v| v.trim() == "1")
        {
            r.skipped_tdm_noai += 1;
            continue;
        }
        let ct = header(&f.headers, "content-type")
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ct.is_empty()
            && !ct.starts_with("image/")
            && !ct.starts_with("application/octet-stream")
        {
            r.not_image += 1;
            continue;
        }
        let digest = Sha256::digest(&f.body);
        let mut k16 = [0u8; 16];
        k16.copy_from_slice(&digest[..16]);
        if !seen_digests.lock().unwrap().insert(k16) {
            r.duplicate += 1;
            continue;
        }
        let Some(res) = shrink(&f.body, icfg) else {
            r.undecodable += 1;
            continue;
        };
        let Ok((jpeg, w, h, ow, oh)) = res else {
            r.too_small += 1;
            continue;
        };
        let (license, license_from) = match xmp_license(&f.body) {
            Some(l) => (Some(l), Some("xmp")),
            None => match link_license(&f.headers) {
                Some(l) => (Some(l), Some("cabecera Link")),
                None => match &p.page_license {
                    Some(l) => (Some(l.clone()), Some("página")),
                    None => (None, None),
                },
            },
        };
        if license.is_some() {
            r.with_license += 1;
        }
        let meta = Meta {
            caption: &p.caption,
            lang: p.lang.as_deref(),
            source: &p.source,
            image_url: &p.image_url,
            page_url: &p.page_url,
            license,
            license_from,
            width: w,
            height: h,
            original_width: ow,
            original_height: oh,
            original_bytes: f.body.len(),
            original_sha256: digest.iter().map(|b| format!("{b:02x}")).collect(),
            fetched: crate::warcwriter::iso8601(std::time::SystemTime::now()),
        };
        let k = key(&p.image_url);
        tar.add(&format!("{k}.jpg"), &jpeg)?;
        tar.add(
            &format!("{k}.json"),
            &serde_json::to_vec(&meta).unwrap_or_default(),
        )?;
        r.saved += 1;
        r.bytes += jpeg.len() as u64;
    }
    tar.finish()?;
    Ok(r)
}

/// Descarga las imágenes de todos los pares, varios hosts a la vez (los que
/// tienen más imágenes primero).
pub fn download(
    pairs_path: &Path,
    out: &Path,
    cfg: &Config,
    icfg: &ImageConfig,
    progress: &(dyn Fn(&str) + Sync),
) -> io::Result<Report> {
    fs::create_dir_all(out)?;
    let by_host = load_pairs_excluding(pairs_path, icfg.max_per_host, &icfg.exclude_pages)?;
    let mut hosts: Vec<(String, Vec<Pair>)> = by_host.into_iter().collect();
    hosts.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    let total: usize = hosts.iter().map(|h| h.1.len()).sum();
    progress(&format!("{} imágenes de {} hosts", total, hosts.len()));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let report = Mutex::new(Report::default());
    let seen = Mutex::new(HashSet::new());
    let first_err: Mutex<Option<io::Error>> = Mutex::new(None);
    std::thread::scope(|sc| {
        for _ in 0..icfg.jobs.max(1) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((h, ps)) = hosts.get(i) else { break };
                match host_images(h, ps, cfg, icfg, out, &seen) {
                    Ok(r) => {
                        let mut g = report.lock().unwrap();
                        g.add(&r);
                        progress(&format!(
                            "{h}: {} de {}; van {} imágenes ({:.0} MB) de {} hosts",
                            r.saved,
                            ps.len(),
                            g.saved,
                            g.bytes as f64 / 1e6,
                            g.hosts
                        ));
                    }
                    Err(e) => {
                        progress(&format!("error en {h}: {e}"));
                        if matches!(
                            e.kind(),
                            io::ErrorKind::StorageFull | io::ErrorKind::PermissionDenied
                        ) {
                            next.store(usize::MAX / 2, std::sync::atomic::Ordering::Relaxed);
                            first_err.lock().unwrap().get_or_insert(e);
                        }
                    }
                }
            });
        }
    });
    if let Some(e) = first_err.into_inner().unwrap() {
        return Err(e);
    }
    let r = report.into_inner().unwrap();
    let _ = fs::write(
        out.join("informe.json"),
        serde_json::to_vec_pretty(&r).unwrap_or_default(),
    );
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_and_link_licenses() {
        let xmp = br#"<x:xmpmeta><rdf:Description xmpRights:WebStatement="https://creativecommons.org/licenses/by-sa/4.0/"/></x:xmpmeta>"#;
        assert_eq!(
            xmp_license(xmp).as_deref(),
            Some("https://creativecommons.org/licenses/by-sa/4.0/")
        );
        assert_eq!(xmp_license(b"sin licencia"), None);
        let h = vec![(
            "Link".to_string(),
            "<https://creativecommons.org/publicdomain/zero/1.0/>; rel=\"license\"".to_string(),
        )];
        assert_eq!(
            link_license(&h).as_deref(),
            Some("https://creativecommons.org/publicdomain/zero/1.0/")
        );
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// Servidor local: robots.txt que cierra /privado/, una imagen grande,
    /// otra con `noimageai`, una pequeña, una repetida y una página HTML.
    fn serve(seen: std::sync::Arc<Mutex<Vec<String>>>) -> String {
        use std::io::{BufRead, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let big = png(900, 500);
        let small = png(60, 60);
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                seen.lock().unwrap().push(path.clone());
                let (status, ct, extra, body): (&str, &str, &str, Vec<u8>) = match path.as_str() {
                    "/robots.txt" => (
                        "200 OK",
                        "text/plain",
                        "",
                        b"User-agent: *\nDisallow: /privado/\n".to_vec(),
                    ),
                    "/a.png" | "/copia.png" | "/privado/x.png" => {
                        ("200 OK", "image/png", "", big.clone())
                    }
                    "/noai.png" => (
                        "200 OK",
                        "image/png",
                        "X-Robots-Tag: noimageai\r\n",
                        big.clone(),
                    ),
                    "/cc.png" => (
                        "200 OK",
                        "image/png",
                        "Link: <https://creativecommons.org/licenses/by/4.0/>; rel=\"license\"\r\n",
                        png(700, 700),
                    ),
                    "/peq.png" => ("200 OK", "image/png", "", small.clone()),
                    "/pagina.png" => ("200 OK", "text/html", "", b"<html></html>".to_vec()),
                    _ => ("404 Not Found", "text/plain", "", b"no".to_vec()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(&body);
            }
        });
        addr
    }

    #[test]
    fn downloads_with_rules_and_resumes() {
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let base = serve(seen.clone());
        let pair = |p: &str| Pair {
            image_url: format!("{base}{p}"),
            caption: format!("texto de {p}"),
            source: "alt".into(),
            page_url: format!("{base}/"),
            page_license: None,
            lang: Some("es".into()),
        };
        let pairs: Vec<Pair> = [
            "/a.png",
            "/noai.png",
            "/peq.png",
            "/copia.png",
            "/privado/x.png",
            "/cc.png",
            "/pagina.png",
            "/falta.png",
        ]
        .iter()
        .map(|p| pair(p))
        .collect();
        let cfg = Config {
            contact: "pruebas@example.org".into(),
            min_delay: std::time::Duration::from_millis(1),
            max_page_bytes: 5 << 20,
            max_pdf_bytes: 0,
            timeout: std::time::Duration::from_secs(5),
            lang_filter: None,
        };
        let dir = std::env::temp_dir().join(format!("auralis-imagenes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let digests = Mutex::new(HashSet::new());
        let r = host_images(
            "localhost",
            &pairs,
            &cfg,
            &ImageConfig::default(),
            &dir,
            &digests,
        )
        .unwrap();
        assert_eq!(r.saved, 2, "{r:?}");
        assert_eq!(r.skipped_robots, 1);
        assert_eq!(r.skipped_tdm_noai, 1);
        assert_eq!(r.too_small, 1);
        assert_eq!(r.duplicate, 1);
        assert_eq!(r.not_image, 1);
        assert_eq!(r.http_errors, 1);
        assert_eq!(r.with_license, 1);
        assert!(
            !seen
                .lock()
                .unwrap()
                .iter()
                .any(|p| p.starts_with("/privado/")),
            "pidió algo de /privado/"
        );

        // El tar: dos muestras, jpg + json, con la licencia de la cabecera.
        let tars: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "tar"))
            .collect();
        assert_eq!(tars.len(), 1);
        let mut a = tar::Archive::new(fs::File::open(&tars[0]).unwrap());
        let mut names = Vec::new();
        let mut jsons = Vec::new();
        for e in a.entries().unwrap() {
            let mut e = e.unwrap();
            let n = e.path().unwrap().to_string_lossy().to_string();
            if n.ends_with(".json") {
                let mut s = String::new();
                e.read_to_string(&mut s).unwrap();
                jsons.push(serde_json::from_str::<serde_json::Value>(&s).unwrap());
            }
            names.push(n);
        }
        assert_eq!(names.len(), 4);
        let cc = jsons
            .iter()
            .find(|j| j["image_url"].as_str().unwrap().ends_with("/cc.png"))
            .unwrap();
        assert_eq!(
            cc["license"],
            "https://creativecommons.org/licenses/by/4.0/"
        );
        assert_eq!(cc["license_from"], "cabecera Link");
        assert_eq!(cc["width"], 384);
        assert_eq!(cc["caption"], "texto de /cc.png");

        // Reanudar: solo se vuelve a pedir la que dio error de red, ninguna
        // ya hecha (la 404 cuenta como hecha).
        let before = seen.lock().unwrap().len();
        let r2 = host_images(
            "localhost",
            &pairs,
            &cfg,
            &ImageConfig::default(),
            &dir,
            &Mutex::new(HashSet::new()),
        )
        .unwrap();
        assert_eq!(r2.tried, 0, "{r2:?}");
        assert_eq!(seen.lock().unwrap().len(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shrinks_and_filters() {
        let cfg = ImageConfig::default();
        let (jpeg, w, h, ow, oh) = shrink(&png(1000, 600), &cfg).unwrap().unwrap();
        assert_eq!((ow, oh), (1000, 600));
        assert_eq!(w.max(h), 384);
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(shrink(&png(100, 100), &cfg).unwrap().is_err(), "pequeña");
        assert!(shrink(&png(1400, 200), &cfg).unwrap().is_err(), "alargada");
        assert!(shrink(b"no es una imagen", &cfg).is_none());
    }
}
