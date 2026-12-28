//! Compactado del HTML antes de guardarlo en WARC propio.
//!
//! El texto se extrae después ([`crate::extract`]), así que se quita lo que
//! la extracción ya descarta: `script`, `style`, `svg`, `noscript`,
//! `template`, `math`, `iframe`, `object` y `canvas` con su contenido,
//! comentarios, atributos de presentación o de JavaScript (`style`, `on*`,
//! `data-*`, `srcset`, `aria-*` salvo `aria-hidden`…) y espacios repetidos
//! fuera de `pre` y `textarea`. Se conservan las etiquetas, `class`, `id`,
//! `role`, `hidden`, `aria-hidden`, `href`, `rel`, `lang` y los `<meta>`, que
//! usan el contenido principal, el idioma y las reservas `noai`, y de las
//! imágenes `src`, `alt`, `width` y `height`, para sacar pares imagen-texto.
//!
//! Con 1895 páginas reales de 12 sitios (diciembre de 2026) el HTML baja de
//! 97,9 KB a 41,3 KB por página, y ya en gzip de 22,4 KB a 9,7 KB: un 57 %
//! menos. El texto, el título, la lengua, las metas robots y TDM y el
//! contenido principal salen iguales en todas (`examples/compactcheck.rs`).

/// Elementos que se quitan enteros, con su contenido.
const DROP: &[&[u8]] = &[
    b"script",
    b"style",
    b"svg",
    b"noscript",
    b"template",
    b"math",
    b"iframe",
    b"object",
    b"canvas",
];

/// Elementos cuyo texto se copia tal cual.
const RAW: &[&[u8]] = &[b"pre", b"textarea"];

fn drop_attr(name: &[u8]) -> bool {
    let n = name.to_ascii_lowercase();
    if n == b"aria-hidden" {
        return false;
    }
    n.starts_with(b"on")
        || n.starts_with(b"data-")
        || n.starts_with(b"aria-")
        || matches!(
            &n[..],
            b"style"
                | b"srcset"
                | b"sizes"
                | b"loading"
                | b"decoding"
                | b"tabindex"
                | b"target"
                | b"integrity"
                | b"crossorigin"
                | b"referrerpolicy"
                | b"fetchpriority"
                | b"jsaction"
                | b"jsname"
                | b"jscontroller"
                | b"nonce"
        )
}

fn find_ci(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len())
        .find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// Posición tras el cierre `</name ...>` desde `from`, o el final.
fn skip_to_close(src: &[u8], from: usize, name: &[u8]) -> usize {
    let mut i = from;
    loop {
        let Some(p) = find_ci(src, i, b"</") else {
            return src.len();
        };
        let q = p + 2;
        if src.len() >= q + name.len()
            && src[q..q + name.len()].eq_ignore_ascii_case(name)
            && src
                .get(q + name.len())
                .map_or(true, |c| !c.is_ascii_alphanumeric() && *c != b'-')
        {
            return src[q..]
                .iter()
                .position(|&c| c == b'>')
                .map_or(src.len(), |e| q + e + 1);
        }
        i = q;
    }
}

/// Fin (posición tras el `>`) de una etiqueta que empieza en `start` (el
/// `<`). Un `>` dentro del valor entrecomillado de un atributo no la cierra
/// (`alt="a > b"`); las comillas solo cuentan tras un `=`.
pub(crate) fn tag_end_opt(src: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < src.len() {
        match src[i] {
            b'>' => return Some(i + 1),
            b'=' => {
                i += 1;
                while i < src.len() && src[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < src.len() && (src[i] == b'"' || src[i] == b'\'') {
                    let q = src[i];
                    i += src[i + 1..].iter().position(|&c| c == q)? + 2;
                    continue;
                }
                continue;
            }
            _ => i += 1,
        }
    }
    None
}

fn tag_end(src: &[u8], start: usize) -> usize {
    tag_end_opt(src, start).unwrap_or(src.len())
}

/// Reescribe una etiqueta de apertura quitando atributos.
fn rewrite_tag(tag: &[u8], out: &mut Vec<u8>) {
    // tag = "<name attrs... >"
    let mut i = 1;
    while i < tag.len() && !tag[i].is_ascii_whitespace() && tag[i] != b'>' && tag[i] != b'/' {
        i += 1;
    }
    out.extend_from_slice(&tag[..i]);
    let end = tag.len() - usize::from(tag.ends_with(b">"));
    while i < end {
        let c = tag[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'/' {
            out.push(b'/');
            i += 1;
            continue;
        }
        let ns = i;
        while i < end
            && !tag[i].is_ascii_whitespace()
            && tag[i] != b'='
            && tag[i] != b'>'
            && tag[i] != b'/'
        {
            i += 1;
        }
        if i == ns {
            i += 1;
            continue;
        }
        let name = &tag[ns..i];
        let mut j = i;
        while j < end && tag[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut ve = i;
        if j < end && tag[j] == b'=' {
            j += 1;
            while j < end && tag[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < end && (tag[j] == b'"' || tag[j] == b'\'') {
                let q = tag[j];
                let close = tag[j + 1..end]
                    .iter()
                    .position(|&c| c == q)
                    .map_or(end, |p| j + 1 + p + 1);
                ve = close;
            } else {
                while j < end && !tag[j].is_ascii_whitespace() && tag[j] != b'>' {
                    j += 1;
                }
                ve = j;
            }
        }
        if !drop_attr(name) {
            out.push(b' ');
            out.extend_from_slice(&tag[ns..ve.max(i)]);
        }
        i = ve.max(i);
    }
    if tag.ends_with(b">") {
        out.push(b'>');
    }
}

fn tag_name(src: &[u8], start: usize) -> &[u8] {
    let mut e = start;
    while e < src.len() && (src[e].is_ascii_alphanumeric() || src[e] == b'-' || src[e] == b':') {
        e += 1;
    }
    &src[start..e]
}

/// HTML compactado. No cambia el texto que extrae [`crate::extract`].
pub fn compact_html(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2);
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        if c == b'<' {
            if src[i..].starts_with(b"<!--") {
                i = find_ci(src, i + 4, b"-->").map_or(src.len(), |p| p + 3);
                continue;
            }
            let closing = src.get(i + 1) == Some(&b'/');
            let ns = i + 1 + usize::from(closing);
            let name = tag_name(src, ns);
            if name.is_empty() || !name[0].is_ascii_alphabetic() {
                // `<!doctype`, `<?xml` o un `<` suelto: se copia tal cual.
                if src.get(i + 1).is_some_and(|c| *c == b'!' || *c == b'?') {
                    let e = tag_end(src, i);
                    out.extend_from_slice(&src[i..e]);
                    i = e;
                } else {
                    out.push(c);
                    i += 1;
                }
                continue;
            }
            let lname = name.to_ascii_lowercase();
            let e = tag_end(src, i);
            if !closing && DROP.contains(&&lname[..]) {
                let self_closing = src[..e].ends_with(b"/>");
                i = if self_closing {
                    e
                } else {
                    skip_to_close(src, e, &lname)
                };
                continue;
            }
            if closing && DROP.contains(&&lname[..]) {
                i = e;
                continue;
            }
            if closing {
                out.extend_from_slice(b"</");
                out.extend_from_slice(name);
                out.push(b'>');
            } else {
                rewrite_tag(&src[i..e], &mut out);
            }
            i = e;
            if !closing && RAW.contains(&&lname[..]) {
                let close = skip_to_close(src, i, &lname);
                // Texto de dentro tal cual, y el cierre.
                out.extend_from_slice(&src[i..close]);
                i = close;
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            let s = i;
            while i < src.len() && src[i].is_ascii_whitespace() {
                i += 1;
            }
            out.push(if src[s..i].contains(&b'\n') {
                b'\n'
            } else {
                b' '
            });
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(s: &str) -> String {
        String::from_utf8(compact_html(s.as_bytes())).unwrap()
    }

    #[test]
    fn drops_scripts_styles_comments() {
        assert_eq!(
            c("<p>a<script>var x='</p>';</script>b<!-- c --> <STYLE>p{}</style>d</p>"),
            "<p>ab d</p>"
        );
        assert_eq!(c("<svg><path d='x'/></svg>t"), "t");
        assert_eq!(c("<script src=x.js />t"), "t");
    }

    #[test]
    fn keeps_useful_attributes() {
        assert_eq!(
            c(
                r#"<div class="nav x" style="color:red" data-id=3 onclick="f()" aria-label="m" aria-hidden="true" id=y hidden>t</div>"#
            ),
            r#"<div class="nav x" aria-hidden="true" id=y hidden>t</div>"#
        );
        assert_eq!(
            c(
                r#"<meta name="robots" content="noai"><a href='/a b' rel=nofollow target=_blank>x</a>"#
            ),
            r#"<meta name="robots" content="noai"><a href='/a b' rel=nofollow>x</a>"#
        );
        assert_eq!(
            c(r#"<img alt="a > b" src=x>"#),
            r#"<img alt="a > b" src=x>"#
        );
    }

    #[test]
    fn whitespace_and_pre() {
        assert_eq!(c("<p>a   b\n\n  c</p>"), "<p>a b\nc</p>");
        assert_eq!(c("<pre>a   b\n\n c</pre> x"), "<pre>a   b\n\n c</pre> x");
        assert_eq!(c("<!DOCTYPE html>\n<html>"), "<!DOCTYPE html>\n<html>");
        assert_eq!(c("1 < 2"), "1 < 2");
    }

    #[test]
    fn unterminated_input_does_not_panic() {
        for s in [
            "<script>abc",
            "<div class=\"x",
            "<!-- x",
            "<",
            "</",
            "<pre>abc",
            "<a href='x",
        ] {
            let _ = compact_html(s.as_bytes());
        }
        // Multibyte: se trabaja en bytes y no se corta nada a medias.
        assert_eq!(c("<p>niño  ñ</p>"), "<p>niño ñ</p>");
    }
}
