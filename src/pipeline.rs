//! De un registro WARC a un documento con procedencia, o a un motivo de descarte.
//!
//! Orden de las comprobaciones: tipo de registro, estado HTTP, tipo MIME,
//! reservas de derechos (cabecera `X-Robots-Tag`, `tdm-reservation` y
//! `<meta name="robots">`), longitud y calidad mínimas y, por último,
//! duplicados. Cada descarte se cuenta por motivo para el informe.

use crate::dedup;
use crate::extract;
use crate::http::Response;
use crate::robots;
use crate::warc::Record;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Config {
    /// Caracteres mínimos del texto extraído.
    pub min_chars: usize,
    /// Fracción mínima de letras sobre los caracteres no blancos.
    pub min_letter_ratio: f64,
    /// Fracción máxima de líneas repetidas dentro del documento.
    pub max_dup_line_ratio: f64,
    /// Deduplicación aproximada entre documentos.
    pub dedup: Option<dedup::Params>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_chars: 300,
            min_letter_ratio: 0.6,
            max_dup_line_ratio: 0.3,
            dedup: Some(dedup::Params::default()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    NotResponse,
    NotHttp,
    Status,
    NotHtml,
    /// `X-Robots-Tag` o `<meta name="robots">` con `noai` u otra exclusión.
    AiOptOut,
    /// Reserva TDM (W3C TDMRep) en cabecera o `<meta>`.
    TdmReserved,
    TooShort,
    LowQuality,
    NearDuplicate,
}

/// Documento resultante, una línea JSONL por documento.
#[derive(Debug, Clone, Serialize)]
pub struct Doc {
    pub url: String,
    pub fetched_at: Option<String>,
    pub warc_file: String,
    pub warc_record_id: Option<String>,
    pub warc_index: u64,
    pub lang_declared: Option<String>,
    pub title: Option<String>,
    /// `tdm-policy` declarada, para revisarla aunque no haya reserva.
    pub tdm_policy: Option<String>,
    pub sha256: String,
    pub chars: usize,
    pub text: String,
}

pub struct Pipeline {
    cfg: Config,
    index: Option<dedup::Index>,
    pub kept: u64,
    pub skipped: BTreeMap<Skip, u64>,
}

impl Pipeline {
    pub fn new(cfg: Config) -> Self {
        Self {
            index: cfg.dedup.map(dedup::Index::new),
            cfg,
            kept: 0,
            skipped: BTreeMap::new(),
        }
    }

    pub fn process(&mut self, rec: &Record, warc_file: &str) -> Result<Doc, Skip> {
        let out = self.inner(rec, warc_file);
        match &out {
            Ok(_) => self.kept += 1,
            Err(s) => *self.skipped.entry(*s).or_default() += 1,
        }
        out
    }

    fn inner(&mut self, rec: &Record, warc_file: &str) -> Result<Doc, Skip> {
        if rec.warc_type() != Some("response") {
            return Err(Skip::NotResponse);
        }
        let resp = Response::parse(&rec.body).ok_or(Skip::NotHttp)?;
        if resp.status != 200 {
            return Err(Skip::Status);
        }
        let mime = resp.mime().unwrap_or_default();
        if mime != "text/html" && mime != "application/xhtml+xml" {
            return Err(Skip::NotHtml);
        }
        if resp.headers_all("X-Robots-Tag").any(robots::forbids_ai) {
            return Err(Skip::AiOptOut);
        }
        if resp.header("tdm-reservation").map(str::trim) == Some("1") {
            return Err(Skip::TdmReserved);
        }

        let html = extract::decode(resp.body, resp.charset().as_deref());
        let page = extract::html(&html);
        if page.tdm_reserved {
            return Err(Skip::TdmReserved);
        }
        if page.robots_meta.iter().any(|m| robots::forbids_ai(m)) {
            return Err(Skip::AiOptOut);
        }

        let chars = page.text.chars().count();
        if chars < self.cfg.min_chars {
            return Err(Skip::TooShort);
        }
        if !quality_ok(&page.text, &self.cfg) {
            return Err(Skip::LowQuality);
        }
        if let Some(idx) = self.index.as_mut() {
            if idx.insert(&page.text).is_some() {
                return Err(Skip::NearDuplicate);
            }
        }

        Ok(Doc {
            url: rec.target_uri().unwrap_or_default().to_string(),
            fetched_at: rec.date().map(str::to_string),
            warc_file: warc_file.to_string(),
            warc_record_id: rec.record_id().map(str::to_string),
            warc_index: rec.index,
            lang_declared: page.lang,
            title: page.title,
            tdm_policy: page.tdm_policy,
            sha256: hex(&Sha256::digest(page.text.as_bytes())),
            chars,
            text: page.text,
        })
    }
}

fn quality_ok(text: &str, cfg: &Config) -> bool {
    let (mut letters, mut visible) = (0usize, 0usize);
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        visible += 1;
        if c.is_alphabetic() {
            letters += 1;
        }
    }
    if visible == 0 || (letters as f64) < cfg.min_letter_ratio * visible as f64 {
        return false;
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let unique: std::collections::HashSet<&str> = lines.iter().copied().collect();
    let dup = lines.len() - unique.len();
    (dup as f64) <= cfg.max_dup_line_ratio * lines.len().max(1) as f64
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::warc::WarcReader;

    fn response(uri: &str, headers: &str, html: &str) -> Record {
        let http = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{headers}\r\n{html}"
        );
        let raw = format!(
            "WARC/1.0\r\nWARC-Type: response\r\nWARC-Target-URI: {uri}\r\n\
             WARC-Date: 2026-01-01T00:00:00Z\r\nContent-Length: {}\r\n\r\n{http}\r\n\r\n",
            http.len()
        );
        WarcReader::new(raw.as_bytes())
            .next_record()
            .unwrap()
            .unwrap()
    }

    fn body(n: usize) -> String {
        let p = "El hidalgo leía libros de caballerías con tanta afición que olvidó la caza. ";
        format!(
            "<html lang=\"es\"><body><p>{}</p></body></html>",
            p.repeat(n)
        )
    }

    #[test]
    fn keeps_a_good_page_with_provenance() {
        let mut p = Pipeline::new(Config::default());
        let doc = p
            .process(&response("https://e.es/a", "", &body(6)), "f.warc.gz")
            .unwrap();
        assert_eq!(doc.url, "https://e.es/a");
        assert_eq!(doc.lang_declared.as_deref(), Some("es"));
        assert_eq!(doc.sha256.len(), 64);
        assert_eq!(p.kept, 1);
    }

    #[test]
    fn respects_opt_outs() {
        let mut p = Pipeline::new(Config::default());
        let r = response("u", "X-Robots-Tag: noai\r\n", &body(6));
        assert_eq!(p.process(&r, "f").unwrap_err(), Skip::AiOptOut);
        let r = response("u", "tdm-reservation: 1\r\n", &body(6));
        assert_eq!(p.process(&r, "f").unwrap_err(), Skip::TdmReserved);
        let html = body(6).replace(
            "<body>",
            "<head><meta name=\"tdm-reservation\" content=\"1\"></head><body>",
        );
        assert_eq!(
            p.process(&response("u", "", &html), "f").unwrap_err(),
            Skip::TdmReserved
        );
    }

    #[test]
    fn short_and_duplicates() {
        let mut p = Pipeline::new(Config::default());
        assert_eq!(
            p.process(&response("u", "", &body(1)), "f").unwrap_err(),
            Skip::TooShort
        );
        p.process(&response("a", "", &body(6)), "f").unwrap();
        let again = p.process(&response("b", "", &body(6)), "f").unwrap_err();
        assert_eq!(again, Skip::NearDuplicate);
        assert_eq!(p.skipped[&Skip::NearDuplicate], 1);
    }
}
