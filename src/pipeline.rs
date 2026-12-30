//! De un registro WARC a un documento con procedencia, o a un motivo de descarte.
//!
//! Orden de las comprobaciones: tipo de registro, estado HTTP, tipo MIME,
//! reservas de derechos (cabecera `X-Robots-Tag`, `tdm-reservation` y
//! `<meta name="robots">`), contenido principal, longitud mínima, idioma,
//! calidad, borrado de datos personales y, por último, duplicados. Cada descarte se cuenta por
//! motivo para el informe.

use crate::content;
use crate::dedup;
use crate::extract;
use crate::http::Response;
use crate::langid;
use crate::pii;
use crate::quality;
use crate::robots;
use crate::warc::Record;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Config {
    /// Caracteres mínimos del texto extraído.
    pub min_chars: usize,
    /// Quedarse solo con el contenido principal (sin menús, pies…).
    /// `None` guarda todos los bloques.
    pub main_content: Option<content::Params>,
    /// Reglas de calidad (ver [`quality`]).
    pub quality: quality::Params,
    /// Deduplicación aproximada entre documentos.
    pub dedup: Option<dedup::Params>,
    /// Lenguas que se guardan (vacío: todas). Requiere un modelo de idioma.
    pub langs: Vec<String>,
    /// Ventaja mínima, en nats por n-grama, de la lengua elegida sobre la segunda.
    pub min_lang_margin: f64,
    /// Ajuste mínimo a la lengua elegida (ver [`langid::Guess::fit`]): por
    /// debajo, el texto es de una lengua que el modelo no tiene.
    pub min_lang_fit: f64,
    /// Sustituir correos, teléfonos, DNI/NIE e IBAN por marcas.
    pub redact_pii: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_chars: 300,
            main_content: Some(content::Params::default()),
            quality: quality::Params::default(),
            dedup: Some(dedup::Params::default()),
            langs: Vec::new(),
            min_lang_margin: 0.02,
            min_lang_fit: -1.25,
            redact_pii: true,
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
    /// Lengua no pedida, que el modelo no tiene o detección demasiado dudosa.
    Language,
    NearDuplicate,
    /// Un fallo interno con este registro (pánico capturado). Es un error
    /// nuestro: el informe lo cuenta para poder buscarlo.
    InternalError,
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
    /// Lengua detectada por el modelo propio, si se usó.
    pub lang: Option<String>,
    pub lang_margin: Option<f64>,
    pub lang_fit: Option<f64>,
    /// Datos personales sustituidos por marcas.
    pub pii_redacted: u32,
    /// Bloques de la página y cuántos quedaron como contenido principal.
    pub blocks: usize,
    pub blocks_kept: usize,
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
    model: Option<std::sync::Arc<langid::Model>>,
    pub kept: u64,
    pub skipped: BTreeMap<Skip, u64>,
    pub pii: pii::Counts,
    /// Descartes por calidad, por regla.
    pub quality_fails: BTreeMap<&'static str, u64>,
    /// Líneas de aviso (cookies, JavaScript, derechos) quitadas.
    pub notices_removed: u64,
    /// Documentos guardados por lengua detectada.
    pub by_lang: BTreeMap<String, u64>,
}

impl Pipeline {
    pub fn new(cfg: Config) -> Self {
        Self::with_model(cfg, None)
    }

    pub fn with_model(cfg: Config, model: Option<std::sync::Arc<langid::Model>>) -> Self {
        Self {
            index: cfg.dedup.map(dedup::Index::new),
            cfg,
            model,
            kept: 0,
            skipped: BTreeMap::new(),
            pii: pii::Counts::default(),
            quality_fails: BTreeMap::new(),
            notices_removed: 0,
            by_lang: BTreeMap::new(),
        }
    }

    /// Procesa un registro. Si algo entra en pánico con un registro raro, ese
    /// registro se descarta como `InternalError` y el resto del WARC sigue.
    pub fn process(&mut self, rec: &Record, warc_file: &str) -> Result<Doc, Skip> {
        let out =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.inner(rec, warc_file)))
                .unwrap_or(Err(Skip::InternalError));
        match &out {
            Ok(_) => self.kept += 1,
            Err(s) => *self.skipped.entry(*s).or_default() += 1,
        }
        out
    }

    fn inner(&mut self, rec: &Record, warc_file: &str) -> Result<Doc, Skip> {
        // Texto ya extraído por el rastreador (de un PDF): no hay HTML ni
        // cabeceras HTTP, se pasa directo a lengua, calidad y demás.
        if rec.warc_type() == Some("conversion")
            && rec
                .header("Content-Type")
                .is_some_and(|c| c.to_ascii_lowercase().starts_with("text/plain"))
        {
            let mut text = String::from_utf8_lossy(&rec.body).into_owned();
            // Texto de PDF guardado por una versión anterior: se unen las
            // líneas de cada párrafo (con la actual ya viene unido).
            if rec.header("WARC-Auralis-Source") == Some("application/pdf") {
                text = crate::pdf::rejoin(&text);
            }
            let n = text.lines().count();
            let page = extract::Page {
                text,
                ..extract::Page::default()
            };
            return self.finish(rec, warc_file, page, n, n);
        }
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
        let (mut page, blocks) = extract::html_blocks(&html);
        if page.tdm_reserved {
            return Err(Skip::TdmReserved);
        }
        if page.robots_meta.iter().any(|m| robots::forbids_ai(m)) {
            return Err(Skip::AiOptOut);
        }

        let (n_blocks, kept_blocks) = match &self.cfg.main_content {
            Some(p) => {
                let sel = content::select(&blocks, p);
                page.text = sel.text;
                (sel.blocks, sel.kept)
            }
            None => (blocks.len(), blocks.len()),
        };
        self.finish(rec, warc_file, page, n_blocks, kept_blocks)
    }

    /// Lo común a páginas y textos ya extraídos: longitud, lengua, avisos,
    /// calidad, datos personales y duplicados.
    fn finish(
        &mut self,
        rec: &Record,
        warc_file: &str,
        mut page: extract::Page,
        n_blocks: usize,
        kept_blocks: usize,
    ) -> Result<Doc, Skip> {
        if page.text.chars().count() < self.cfg.min_chars {
            return Err(Skip::TooShort);
        }

        let guess = self.model.as_ref().and_then(|m| m.guess(&page.text));
        if self.model.is_some() {
            let ok = guess.as_ref().is_some_and(|g| {
                g.margin >= self.cfg.min_lang_margin
                    && g.fit >= self.cfg.min_lang_fit
                    && (self.cfg.langs.is_empty() || self.cfg.langs.contains(&g.lang))
            });
            if !ok {
                return Err(Skip::Language);
            }
        }

        let lang = guess
            .as_ref()
            .map(|g| g.lang.as_str())
            .or(page.lang.as_deref().map(|l| {
                // `es-ES` → `es`
                l.split(['-', '_']).next().unwrap_or(l)
            }));
        let (clean, notices) = quality::strip_notices(&page.text);
        page.text = clean;
        self.notices_removed += notices as u64;
        if let Err(rule) = quality::check(&page.text, lang, &self.cfg.quality) {
            *self.quality_fails.entry(rule).or_default() += 1;
            return Err(Skip::LowQuality);
        }

        let (text, pii_counts) = if self.cfg.redact_pii {
            pii::redact(&page.text)
        } else {
            (page.text, pii::Counts::default())
        };

        if let Some(idx) = self.index.as_mut() {
            if idx.insert(&text).is_some() {
                return Err(Skip::NearDuplicate);
            }
        }
        self.pii.email += pii_counts.email;
        self.pii.phone += pii_counts.phone;
        self.pii.id += pii_counts.id;
        self.pii.iban += pii_counts.iban;
        if let Some(g) = &guess {
            *self.by_lang.entry(g.lang.clone()).or_default() += 1;
        }

        Ok(Doc {
            url: rec.target_uri().unwrap_or_default().to_string(),
            fetched_at: rec.date().map(str::to_string),
            warc_file: warc_file.to_string(),
            warc_record_id: rec.record_id().map(str::to_string),
            warc_index: rec.index,
            lang_declared: page.lang,
            lang: guess.as_ref().map(|g| g.lang.clone()),
            lang_margin: guess.as_ref().map(|g| g.margin),
            lang_fit: guess.as_ref().map(|g| g.fit),
            pii_redacted: pii_counts.total(),
            blocks: n_blocks,
            blocks_kept: kept_blocks,
            title: page.title,
            tdm_policy: page.tdm_policy,
            sha256: hex(&Sha256::digest(text.as_bytes())),
            chars: text.chars().count(),
            text,
        })
    }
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
    fn language_filter_and_pii() {
        let mut t = langid::Trainer::new(1 << 12);
        t.add(
            "es",
            "El hidalgo leía libros de caballerías con tanta afición que olvidó la caza.",
        );
        t.add(
            "en",
            "The gentleman read books of chivalry with such delight that he forgot hunting.",
        );
        let cfg = Config {
            langs: vec!["es".into()],
            ..Config::default()
        };
        let mut p = Pipeline::with_model(cfg, Some(std::sync::Arc::new(t.finish())));
        let es = body(6).replace("</p>", " Escribe a hidalgo@mancha.es.</p>");
        let doc = p.process(&response("es", "", &es), "f").unwrap();
        assert_eq!(doc.lang.as_deref(), Some("es"));
        assert_eq!(doc.pii_redacted, 1);
        assert!(doc.text.contains("<EMAIL>") && !doc.text.contains("@"));
        let en = "<p>".to_string()
            + &"The gentleman read books of chivalry with such delight that he forgot hunting. "
                .repeat(6)
            + "</p>";
        assert_eq!(
            p.process(&response("en", "", &en), "f").unwrap_err(),
            Skip::Language
        );
        assert_eq!(p.by_lang["es"], 1);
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
