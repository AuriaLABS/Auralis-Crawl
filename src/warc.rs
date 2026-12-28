//! Lectura en streaming de ficheros WARC 1.0/1.1 (ISO 28500), con o sin gzip.
//!
//! Un registro es: línea de versión, cabeceras hasta una línea vacía, un cuerpo
//! de exactamente `Content-Length` bytes y dos saltos de línea de cierre.
//! Los ficheros de Common Crawl son gzip multimiembro (un miembro por registro);
//! `MultiGzDecoder` los lee seguidos.

use flate2::read::MultiGzDecoder;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// Tamaño máximo de un cuerpo que se acepta. Common Crawl trunca a 1 MiB;
/// esto solo protege de ficheros corruptos.
pub const MAX_BODY: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Record {
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Índice del registro dentro del fichero, desde 0.
    pub index: u64,
}

impl Record {
    /// Valor de una cabecera, sin distinguir mayúsculas (la primera si se repite).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn warc_type(&self) -> Option<&str> {
        self.header("WARC-Type")
    }

    pub fn target_uri(&self) -> Option<&str> {
        self.header("WARC-Target-URI")
    }

    pub fn date(&self) -> Option<&str> {
        self.header("WARC-Date")
    }

    pub fn record_id(&self) -> Option<&str> {
        self.header("WARC-Record-ID")
    }
}

pub struct WarcReader<R: BufRead> {
    inner: R,
    next_index: u64,
}

/// Abre un WARC del disco; si termina en `.gz`, lo descomprime al vuelo.
pub fn open(path: &Path) -> io::Result<WarcReader<Box<dyn BufRead>>> {
    let file = File::open(path)?;
    let gz = path
        .extension()
        .map(|e| e.eq_ignore_ascii_case("gz"))
        .unwrap_or(false);
    let inner: Box<dyn BufRead> = if gz {
        Box::new(BufReader::with_capacity(
            1 << 20,
            MultiGzDecoder::new(BufReader::new(file)),
        ))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, file))
    };
    Ok(WarcReader::new(inner))
}

/// Abre un WARC por HTTP, en streaming y reanudable ([`crate::remote`]).
/// Se descomprime al vuelo si la URL termina en `.gz`.
pub fn open_url(
    url: &str,
    fetcher: std::sync::Arc<crate::remote::Fetcher>,
) -> WarcReader<Box<dyn BufRead>> {
    let r = crate::remote::ResumableReader::new(fetcher, url);
    let inner: Box<dyn BufRead> = if url.ends_with(".gz") {
        Box::new(BufReader::with_capacity(
            1 << 20,
            MultiGzDecoder::new(BufReader::with_capacity(1 << 20, r)),
        ))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, r))
    };
    WarcReader::new(inner)
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

impl<R: BufRead> WarcReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            next_index: 0,
        }
    }

    /// Lee una línea sin el fin de línea. `None` al final del fichero.
    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut buf = Vec::new();
        let n = self.inner.read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Ok(None);
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }

    /// Siguiente registro, o `None` al final.
    pub fn next_record(&mut self) -> io::Result<Option<Record>> {
        // Saltar líneas vacías entre registros.
        let version = loop {
            match self.read_line()? {
                None => return Ok(None),
                Some(l) if l.is_empty() => continue,
                Some(l) => break l,
            }
        };
        if !version.starts_with("WARC/") {
            return Err(bad(format!(
                "se esperaba una línea WARC/, llegó {version:?}"
            )));
        }

        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let line = self
                .read_line()?
                .ok_or_else(|| bad("fin de fichero dentro de las cabeceras"))?;
            if line.is_empty() {
                break;
            }
            // Continuación de la cabecera anterior (línea que empieza con espacio).
            if line.starts_with([' ', '\t']) {
                if let Some(last) = headers.last_mut() {
                    last.1.push(' ');
                    last.1.push_str(line.trim());
                }
                continue;
            }
            let (k, v) = line
                .split_once(':')
                .ok_or_else(|| bad(format!("cabecera sin ':': {line:?}")))?;
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }

        let len: u64 = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Content-Length"))
            .ok_or_else(|| bad("registro sin Content-Length"))?
            .1
            .parse()
            .map_err(|_| bad("Content-Length no numérico"))?;
        if len > MAX_BODY {
            return Err(bad(format!("cuerpo de {len} bytes, más que el máximo")));
        }
        let mut body = vec![0u8; len as usize];
        self.inner.read_exact(&mut body)?;

        let index = self.next_index;
        self.next_index += 1;
        Ok(Some(Record {
            version,
            headers,
            body,
            index,
        }))
    }
}

impl<R: BufRead> Iterator for WarcReader<R> {
    type Item = io::Result<Record>;
    fn next(&mut self) -> Option<Self::Item> {
        self.next_record().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn record(kind: &str, uri: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "WARC/1.0\r\nWARC-Type: {kind}\r\nWARC-Target-URI: {uri}\r\n\
             WARC-Date: 2026-01-01T00:00:00Z\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out.extend_from_slice(b"\r\n\r\n");
        out
    }

    #[test]
    fn reads_consecutive_records() {
        let mut data = record("warcinfo", "", b"software: test\r\n");
        data.extend(record(
            "response",
            "https://ejemplo.es/",
            b"HTTP/1.1 200 OK\r\n\r\nhola",
        ));
        let recs: Vec<Record> = WarcReader::new(&data[..])
            .collect::<io::Result<_>>()
            .unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1].warc_type(), Some("response"));
        assert_eq!(recs[1].target_uri(), Some("https://ejemplo.es/"));
        assert!(recs[1].body.ends_with(b"hola"));
        assert_eq!(recs[1].index, 1);
    }

    #[test]
    fn body_may_contain_blank_lines() {
        let body = b"a\r\n\r\nWARC/1.0\r\n\r\nb";
        let data = record("resource", "x", body);
        let rec = WarcReader::new(&data[..]).next_record().unwrap().unwrap();
        assert_eq!(rec.body, body);
    }

    #[test]
    fn rejects_garbage() {
        let err = WarcReader::new(&b"hola\r\n"[..]).next_record().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn truncated_body_is_an_error() {
        let data = b"WARC/1.0\r\nContent-Length: 10\r\n\r\nabc";
        assert!(WarcReader::new(&data[..]).next_record().is_err());
    }

    #[test]
    fn gzip_multimember() {
        use flate2::write::GzEncoder;
        use std::io::Write;
        let mut gz = Vec::new();
        for i in 0..3 {
            let mut e = GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(&record("response", &format!("u{i}"), b"x"))
                .unwrap();
            gz.extend(e.finish().unwrap());
        }
        let reader = WarcReader::new(BufReader::new(MultiGzDecoder::new(&gz[..])));
        let uris: Vec<String> = reader
            .map(|r| r.unwrap().target_uri().unwrap().to_string())
            .collect();
        assert_eq!(uris, ["u0", "u1", "u2"]);
    }
}
