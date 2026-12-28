//! Respuesta HTTP guardada en un registro WARC `response`: estado, cabeceras y
//! cuerpo. No descomprime `Content-Encoding`: Common Crawl guarda el cuerpo ya
//! decodificado y avisa con `WARC-Identified-Payload-Type`.

#[derive(Debug, Clone)]
pub struct Response<'a> {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: &'a [u8],
}

impl<'a> Response<'a> {
    /// Interpreta el bloque de un registro `response`. `None` si no es HTTP.
    pub fn parse(block: &'a [u8]) -> Option<Self> {
        let end = find(block, b"\r\n\r\n")
            .map(|i| (i, i + 4))
            .or_else(|| find(block, b"\n\n").map(|i| (i, i + 2)))?;
        let head = String::from_utf8_lossy(&block[..end.0]);
        let mut lines = head.lines();
        let status_line = lines.next()?;
        if !status_line.starts_with("HTTP/") {
            return None;
        }
        let status = status_line.split_whitespace().nth(1)?.parse().ok()?;
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        Some(Self {
            status,
            headers,
            body: &block[end.1..],
        })
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Todas las apariciones de una cabecera (p. ej. `X-Robots-Tag`).
    pub fn headers_all<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'s str> + 's {
        self.headers
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Tipo MIME sin parámetros, en minúsculas.
    pub fn mime(&self) -> Option<String> {
        self.header("Content-Type").map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
    }

    /// `charset` declarado en `Content-Type`, en minúsculas.
    pub fn charset(&self) -> Option<String> {
        let ct = self.header("Content-Type")?;
        ct.split(';').skip(1).find_map(|p| {
            let (k, v) = p.split_once('=')?;
            k.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| v.trim().trim_matches('"').to_ascii_lowercase())
        })
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_headers_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=UTF-8\r\n\
                    X-Robots-Tag: noindex\r\nX-Robots-Tag: noai\r\n\r\n<p>hola</p>";
        let r = Response::parse(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.mime().as_deref(), Some("text/html"));
        assert_eq!(r.charset().as_deref(), Some("utf-8"));
        assert_eq!(r.headers_all("x-robots-tag").count(), 2);
        assert_eq!(r.body, b"<p>hola</p>");
    }

    #[test]
    fn not_http() {
        assert!(Response::parse(b"hola\r\n\r\nmundo").is_none());
    }
}
