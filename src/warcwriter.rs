//! Escritura de WARC 1.1 propios, con cada registro en su propio miembro
//! gzip (como Common Crawl), para que [`crate::warc`] y el resto del
//! pipeline los lean igual que los de Common Crawl.
//!
//! Un fichero empieza con un registro `warcinfo` (software, contacto) y
//! sigue con registros `response` cuyo bloque es la respuesta HTTP completa:
//! línea de estado, cabeceras y cuerpo. Se rota a un fichero nuevo al pasar
//! de `max_bytes`.

use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Fecha y hora UTC en ISO 8601 (`2026-12-28T16:05:09Z`).
pub fn iso8601(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Días desde 1970-01-01 a fecha civil (Howard Hinnant, «days_from_civil» inverso).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `urn:uuid:` determinista a partir de un texto (con forma de UUID v4).
pub fn record_id(seed: &str) -> String {
    let h = Sha256::digest(seed.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let x: String = b.iter().map(|v| format!("{v:02x}")).collect();
    format!(
        "<urn:uuid:{}-{}-{}-{}-{}>",
        &x[..8],
        &x[8..12],
        &x[12..16],
        &x[16..20],
        &x[20..]
    )
}

pub struct WarcWriter {
    dir: PathBuf,
    prefix: String,
    info: String,
    max_bytes: u64,
    index: u32,
    written: u64,
    out: Option<BufWriter<File>>,
    pub files: Vec<PathBuf>,
    pub records: u64,
}

impl WarcWriter {
    /// Ficheros `DIR/PREFIJO-00000.warc.gz`, `-00001`… `info` va en el
    /// registro `warcinfo` de cada fichero.
    pub fn new(dir: &Path, prefix: &str, info: &str, max_bytes: u64) -> Self {
        Self {
            dir: dir.to_path_buf(),
            prefix: prefix.to_string(),
            info: info.to_string(),
            max_bytes,
            index: 0,
            written: 0,
            out: None,
            files: Vec::new(),
            records: 0,
        }
    }

    fn member(&mut self, headers: &[(&str, String)], block: &[u8]) -> io::Result<()> {
        let mut head = String::from("WARC/1.1\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n", block.len()));
        let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(head.as_bytes())?;
        gz.write_all(block)?;
        gz.write_all(b"\r\n\r\n")?;
        let bytes = gz.finish()?;
        let out = self.out.as_mut().expect("fichero abierto");
        out.write_all(&bytes)?;
        // Cada registro entero en disco: si se corta el proceso, como mucho
        // se pierde el último, y `batch` lee el resto.
        out.flush()?;
        self.written += bytes.len() as u64;
        Ok(())
    }

    fn ensure_open(&mut self) -> io::Result<()> {
        if self.out.is_some() && self.written < self.max_bytes {
            return Ok(());
        }
        if let Some(mut o) = self.out.take() {
            o.flush()?;
            self.index += 1;
        }
        // No pisar ficheros de una ejecución anterior.
        let path = loop {
            let p = self
                .dir
                .join(format!("{}-{:05}.warc.gz", self.prefix, self.index));
            if !p.exists() {
                break p;
            }
            self.index += 1;
        };
        self.out = Some(BufWriter::new(File::create(&path)?));
        self.written = 0;
        let now = iso8601(SystemTime::now());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let info = self.info.clone();
        self.member(
            &[
                ("WARC-Type", "warcinfo".into()),
                ("WARC-Date", now.clone()),
                ("WARC-Record-ID", record_id(&format!("info {name} {now}"))),
                ("WARC-Filename", name),
                ("Content-Type", "application/warc-fields".into()),
            ],
            info.as_bytes(),
        )?;
        self.files.push(path);
        Ok(())
    }

    /// Guarda una respuesta HTTP completa.
    pub fn response(
        &mut self,
        url: &str,
        status: u16,
        reason: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> io::Result<()> {
        self.response_with(url, status, reason, headers, body, &[])
    }

    /// Como [`Self::response`], con cabeceras WARC de más.
    pub fn response_with(
        &mut self,
        url: &str,
        status: u16,
        reason: &str,
        headers: &[(String, String)],
        body: &[u8],
        extra: &[(&str, String)],
    ) -> io::Result<()> {
        self.ensure_open()?;
        let mut block = format!("HTTP/1.1 {status} {reason}\r\n").into_bytes();
        for (k, v) in headers {
            block.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        block.extend_from_slice(b"\r\n");
        block.extend_from_slice(body);
        let now = iso8601(SystemTime::now());
        let digest: String = Sha256::digest(body)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut fields: Vec<(&str, String)> = vec![
            ("WARC-Type", "response".into()),
            ("WARC-Date", now.clone()),
            (
                "WARC-Record-ID",
                record_id(&format!("{url} {now} {}", self.records)),
            ),
            ("WARC-Target-URI", url.to_string()),
            ("WARC-Payload-Digest", format!("sha256:{digest}")),
            ("Content-Type", "application/http;msgtype=response".into()),
        ];
        fields.extend(extra.iter().cloned());
        self.member(&fields, &block)?;
        self.records += 1;
        Ok(())
    }

    /// Registro `conversion` con el texto sacado de un documento (un PDF):
    /// `Content-Type: text/plain; charset=utf-8` y lo que diga `extra`
    /// (longitud y sha256 del original).
    pub fn conversion(
        &mut self,
        url: &str,
        text: &str,
        extra: &[(&str, String)],
    ) -> io::Result<()> {
        self.ensure_open()?;
        let now = iso8601(SystemTime::now());
        let digest: String = Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut fields: Vec<(&str, String)> = vec![
            ("WARC-Type", "conversion".into()),
            ("WARC-Date", now.clone()),
            (
                "WARC-Record-ID",
                record_id(&format!("{url} {now} {}", self.records)),
            ),
            ("WARC-Target-URI", url.to_string()),
            ("WARC-Block-Digest", format!("sha256:{digest}")),
            ("Content-Type", "text/plain; charset=utf-8".into()),
        ];
        fields.extend(extra.iter().cloned());
        self.member(&fields, text.as_bytes())?;
        self.records += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<Vec<PathBuf>> {
        if let Some(mut o) = self.out.take() {
            o.flush()?;
        }
        Ok(self.files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Response;
    use crate::warc;
    use std::time::Duration;

    #[test]
    fn dates() {
        assert_eq!(iso8601(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + Duration::from_secs(1_798_473_909);
        assert_eq!(iso8601(t), "2026-12-28T16:05:09Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(iso8601(leap), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn record_ids_look_like_uuids() {
        let id = record_id("x");
        assert_eq!(id.len(), "<urn:uuid:>".len() + 36);
        assert_eq!(&id[24..25], "4");
        assert_eq!(record_id("x"), id);
    }

    #[test]
    fn roundtrip_with_our_reader() {
        let d = std::env::temp_dir().join(format!("ac-ww-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut w = WarcWriter::new(&d, "e.es", "software: test\r\n", 1 << 30);
        let h = vec![(
            "Content-Type".to_string(),
            "text/html; charset=utf-8".to_string(),
        )];
        w.response("https://e.es/", 200, "OK", &h, b"<p>hola</p>")
            .unwrap();
        w.response("https://e.es/b", 200, "OK", &h, b"<p>adios</p>")
            .unwrap();
        let files = w.finish().unwrap();
        assert_eq!(files.len(), 1);
        let recs: Vec<_> = warc::open(&files[0]).unwrap().map(Result::unwrap).collect();
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0].warc_type(), Some("warcinfo"));
        assert_eq!(recs[2].target_uri(), Some("https://e.es/b"));
        let r = Response::parse(&recs[1].body).unwrap();
        assert_eq!((r.status, r.body), (200, &b"<p>hola</p>"[..]));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rotates_files() {
        let d = std::env::temp_dir().join(format!("ac-ww-rot-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut w = WarcWriter::new(&d, "x", "i", 1);
        for i in 0..3 {
            w.response(&format!("https://x/{i}"), 200, "OK", &[], b"cuerpo")
                .unwrap();
        }
        assert_eq!(w.finish().unwrap().len(), 3);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
