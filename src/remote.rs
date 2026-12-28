//! Lectura de WARC por HTTP, en streaming y reanudable.
//!
//! [`ResumableReader`] lee una URL como un fichero. Si la conexión se corta o
//! el servidor responde 429, 5xx o un error de red, espera y vuelve a pedir
//! desde el byte en que iba (`Range: bytes=N-`). Se reanuda en bytes
//! comprimidos, así que el descompresor gzip que va encima no nota el corte.
//!
//! - Espera exponencial (1 s, 2 s, 4 s… hasta 60 s) o lo que diga
//!   `Retry-After`. El contador de intentos vuelve a cero cada vez que se
//!   avanza un poco, así que una descarga larga aguanta muchos cortes
//!   separados.
//! - 404, 403 y demás 4xx son definitivos: no se reintentan.
//! - Si el servidor no acepta `Range` (responde 200 a una petición con
//!   `Range`), se descartan los bytes ya leídos para seguir donde iba.
//! - Se identifica con `User-Agent: AuralisCrawl/<versión> (+repositorio)`.
//!
//! Common Crawl sirve sus volcados en `https://data.commoncrawl.org/` y pide
//! no abrir demasiadas conexiones a la vez: el número de descargas
//! simultáneas es el de hilos de `batch` (`--jobs`).

use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

pub const USER_AGENT: &str = concat!(
    "AuralisCrawl/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/AuriaLABS/Auralis-Crawl)"
);

/// Avance sin errores tras el que se reinicia el contador de intentos.
const PROGRESS_RESET: u64 = 1 << 20;

#[derive(Debug, Clone)]
pub struct Fetcher {
    agent: ureq::Agent,
    /// Intentos seguidos sin avanzar antes de rendirse.
    pub retries: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new(Duration::from_secs(1))
    }
}

impl Fetcher {
    pub fn new(base_delay: Duration) -> Self {
        let agent = ureq::AgentBuilder::new()
            .user_agent(USER_AGENT)
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(120))
            .build();
        Self {
            agent,
            retries: 8,
            base_delay,
            max_delay: Duration::from_secs(60),
        }
    }

    fn delay(&self, attempt: u32) -> Duration {
        let d = self.base_delay.saturating_mul(1u32 << attempt.min(16));
        d.min(self.max_delay)
    }
}

pub fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// Estadísticas de una descarga.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub bytes: u64,
    pub reconnects: u32,
}

pub struct ResumableReader {
    fetcher: Arc<Fetcher>,
    url: String,
    offset: u64,
    total: Option<u64>,
    inner: Option<Box<dyn Read + Send + Sync>>,
    failures: u32,
    since_error: u64,
    pub stats: Stats,
}

fn other(msg: String) -> io::Error {
    io::Error::other(msg)
}

impl ResumableReader {
    pub fn new(fetcher: Arc<Fetcher>, url: &str) -> Self {
        Self {
            fetcher,
            url: url.to_string(),
            offset: 0,
            total: None,
            inner: None,
            failures: 0,
            since_error: 0,
            stats: Stats::default(),
        }
    }

    /// Abre la conexión en `self.offset`. Los errores definitivos salen como
    /// `Err`; los transitorios, como `Ok(Some(espera))`.
    fn connect(&mut self) -> io::Result<Option<Duration>> {
        let mut req = self.fetcher.agent.get(&self.url);
        if self.offset > 0 {
            req = req.set("Range", &format!("bytes={}-", self.offset));
        }
        match req.call() {
            Ok(resp) => {
                let status = resp.status();
                let len: Option<u64> = resp.header("Content-Length").and_then(|v| v.parse().ok());
                let mut reader: Box<dyn Read + Send + Sync> = Box::new(resp.into_reader());
                if status == 206 {
                    if self.total.is_none() {
                        self.total = len.map(|l| l + self.offset);
                    }
                } else {
                    if self.total.is_none() {
                        self.total = len;
                    }
                    if self.offset > 0 {
                        // El servidor ignoró el Range: saltar lo ya leído.
                        io::copy(&mut (&mut reader).take(self.offset), &mut io::sink())?;
                    }
                }
                self.inner = Some(reader);
                Ok(None)
            }
            Err(ureq::Error::Status(code, resp)) => {
                if code == 429 || code >= 500 {
                    let after = resp
                        .header("Retry-After")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(Duration::from_secs);
                    Ok(Some(
                        after.unwrap_or_else(|| self.fetcher.delay(self.failures)),
                    ))
                } else {
                    Err(other(format!("{}: HTTP {code}", self.url)))
                }
            }
            Err(ureq::Error::Transport(t)) => {
                let _ = t;
                Ok(Some(self.fetcher.delay(self.failures)))
            }
        }
    }

    fn fail(&mut self, why: &str, wait: Duration) -> io::Result<()> {
        self.inner = None;
        self.failures += 1;
        self.since_error = 0;
        if self.failures > self.fetcher.retries {
            return Err(other(format!(
                "{}: {why}; {} intentos seguidos sin avanzar, en el byte {}",
                self.url, self.failures, self.offset
            )));
        }
        self.stats.reconnects += 1;
        std::thread::sleep(wait);
        Ok(())
    }
}

impl Read for ResumableReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.inner.is_none() {
                if let Some(wait) = self.connect()? {
                    self.fail("respuesta transitoria", wait)?;
                    continue;
                }
            }
            let r = self.inner.as_mut().unwrap().read(buf);
            match r {
                Ok(0) => {
                    if self.total.is_some_and(|t| self.offset < t) {
                        let wait = self.fetcher.delay(self.failures);
                        self.fail("conexión cerrada antes de tiempo", wait)?;
                        continue;
                    }
                    return Ok(0);
                }
                Ok(n) => {
                    self.offset += n as u64;
                    self.stats.bytes += n as u64;
                    self.since_error += n as u64;
                    if self.since_error >= PROGRESS_RESET {
                        self.failures = 0;
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let wait = self.fetcher.delay(self.failures);
                    self.fail(&e.to_string(), wait)?;
                }
            }
        }
    }
}

/// Une una ruta relativa de una lista de Common Crawl (`crawl-data/...`) con
/// la URL base. Las URL completas y las rutas absolutas no se tocan.
pub fn resolve(entry: &str, base: Option<&str>) -> String {
    match base {
        Some(b) if !is_url(entry) && !entry.starts_with('/') => {
            format!(
                "{}/{}",
                b.trim_end_matches('/'),
                entry.trim_start_matches('/')
            )
        }
        _ => entry.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_common_crawl_paths() {
        let base = Some("https://data.commoncrawl.org/");
        assert_eq!(
            resolve("crawl-data/CC-MAIN-2025-51/x.warc.gz", base),
            "https://data.commoncrawl.org/crawl-data/CC-MAIN-2025-51/x.warc.gz"
        );
        assert_eq!(resolve("/datos/x.warc.gz", base), "/datos/x.warc.gz");
        assert_eq!(resolve("https://otro/x", base), "https://otro/x");
        assert_eq!(resolve("x.warc.gz", None), "x.warc.gz");
    }

    #[test]
    fn backoff_is_capped() {
        let f = Fetcher::new(Duration::from_secs(1));
        assert_eq!(f.delay(0), Duration::from_secs(1));
        assert_eq!(f.delay(3), Duration::from_secs(8));
        assert_eq!(f.delay(30), Duration::from_secs(60));
    }
}
