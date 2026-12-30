//! Texto de documentos PDF.
//!
//! Muchos sitios publican lo mejor en PDF (publicaciones, informes, actas,
//! revistas). El rastreador no guarda el PDF, que ocupa cientos de KB o
//! varios MB, sino su texto ya limpio, en un registro WARC `conversion` con
//! la URL, la longitud y el sha256 del original.
//!
//! La extracción es la de `pdf-extract` (Rust puro, sobre `lopdf`), con una
//! limpieza propia:
//! - se quitan las líneas que se repiten en muchas páginas (cabeceras y
//!   pies) y las que solo son un número de página;
//! - se unen las palabras partidas con guion al final de línea;
//! - las líneas de un mismo párrafo se juntan, y los párrafos quedan
//!   separados por un salto de línea.
//!
//! Un PDF escaneado (solo imágenes) no tiene texto: sale vacío y no se
//! guarda.

use std::collections::HashMap;

/// Texto en bruto de un PDF, o `None` si no se puede leer (cifrado, roto,
/// escaneado). Nunca entra en pánico: los fallos de la biblioteca se
/// recogen.
pub fn raw_text(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(b"%PDF") {
        return None;
    }
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes).ok()
    }));
    out.ok().flatten().filter(|t| !t.trim().is_empty())
}

/// Texto de un PDF listo para el pipeline.
pub fn text(bytes: &[u8]) -> Option<String> {
    raw_text(bytes).map(|t| clean(&t)).filter(|t| !t.is_empty())
}

fn norm_line(l: &str) -> String {
    // Para detectar cabeceras y pies: sin números (cambia la página).
    l.chars()
        .filter(|c| !c.is_ascii_digit())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_page_number(l: &str) -> bool {
    let t = l
        .trim()
        .trim_matches(|c: char| c == '-' || c == '–' || c == '|');
    let t = t.trim();
    !t.is_empty()
        && t.len() <= 12
        && (t.chars().all(|c| c.is_ascii_digit())
            || t.to_lowercase()
                .trim_start_matches("página")
                .trim_start_matches("páxina")
                .trim_start_matches("pàgina")
                .trim_start_matches("page")
                .trim_start_matches("pág.")
                .trim_start_matches("p.")
                .trim()
                .chars()
                .all(|c| c.is_ascii_digit() || c == '/' || c == ' '))
}

fn ends_sentence(l: &str) -> bool {
    l.trim_end()
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | ':' | '?' | '!' | '»' | '"' | ')' | ';'))
}

/// Limpia el texto en bruto de un PDF.
pub fn clean(raw: &str) -> String {
    let raw = raw
        .replace('\u{0c}', "\n\n")
        .replace('\r', "")
        // Ligaduras tipográficas: «deﬁnición» → «definición».
        .replace('\u{fb00}', "ff")
        .replace('\u{fb01}', "fi")
        .replace('\u{fb02}', "fl")
        .replace('\u{fb03}', "ffi")
        .replace('\u{fb04}', "ffl")
        .replace('\u{00ad}', "");
    let lines: Vec<&str> = raw.lines().map(str::trim).collect();
    // Cabeceras y pies: líneas cortas que se repiten 3 veces o más.
    let mut freq: HashMap<String, usize> = HashMap::new();
    for l in &lines {
        if !l.is_empty() && l.chars().count() <= 100 {
            *freq.entry(norm_line(l)).or_default() += 1;
        }
    }
    let mut paragraphs: Vec<String> = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        let p = cur.split_whitespace().collect::<Vec<_>>().join(" ");
        if !p.is_empty() {
            out.push(p);
        }
        cur.clear();
    };
    for l in lines {
        if l.is_empty() {
            flush(&mut cur, &mut paragraphs);
            continue;
        }
        if is_page_number(l) {
            continue;
        }
        let n = norm_line(l);
        if !n.is_empty() && freq.get(&n).copied().unwrap_or(0) >= 3 && l.chars().count() <= 100 {
            continue;
        }
        if cur.is_empty() {
            cur.push_str(l);
            continue;
        }
        // Palabra partida: «conoci-» + «miento».
        let starts_lower = l.chars().next().is_some_and(|c| c.is_lowercase());
        if cur.ends_with('-')
            && starts_lower
            && cur.chars().rev().nth(1).is_some_and(|c| c.is_alphabetic())
        {
            cur.pop();
            cur.push_str(l);
        } else if ends_sentence(&cur) && !starts_lower && cur.chars().count() < 60 {
            // Una línea corta que acaba en punto (título, fin de párrafo):
            // párrafo nuevo.
            flush(&mut cur, &mut paragraphs);
            cur.push_str(l);
        } else {
            cur.push(' ');
            cur.push_str(l);
        }
    }
    flush(&mut cur, &mut paragraphs);
    rejoin(&paragraphs.join("\n"))
}

/// Une las líneas que son trozos de un mismo párrafo. Muchos PDF dejan cada
/// línea del original como un párrafo aparte (pdf-extract separa con líneas
/// en blanco cuando el interlineado es grande). Se unen una línea y la
/// siguiente si la primera no acaba en punto y, además, la siguiente empieza
/// en minúscula o la primera es una línea larga (de lado a lado de la
/// página, no un título). Las palabras partidas con guion se recomponen.
/// Vale también para el texto ya guardado de PDF: `batch` lo aplica a los
/// registros `conversion` de PDF.
pub fn rejoin(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(prev) = out.last_mut() {
            let starts_lower = line
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase() || c.is_ascii_digit() && !prev.ends_with('.'));
            let long = prev.chars().count() >= 55;
            if !ends_sentence(prev) && (starts_lower || long) {
                let hyphen = prev.ends_with('-')
                    && line.chars().next().is_some_and(|c| c.is_lowercase())
                    && prev.chars().rev().nth(1).is_some_and(|c| c.is_alphabetic());
                if hyphen {
                    prev.pop();
                } else {
                    prev.push(' ');
                }
                prev.push_str(line);
                continue;
            }
        }
        out.push(line.to_string());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_lines_and_hyphens_and_drops_headers() {
        let raw = "Boletín da Real Academia Galega\n\
                   A lingua galega é unha lingua románica que se fala en Gali-\n\
                   cia e nalgunhas zonas limítrofes. Ten unha longa tradición\n\
                   literaria que comeza na Idade Media.\n\
                   \n\
                   12\n\
                   \u{0c}Boletín da Real Academia Galega\n\
                   Os primeiros textos conservados son do século XII.\n\
                   \n\
                   13\n\
                   \u{0c}Boletín da Real Academia Galega\n\
                   Rosalía de Castro publicou Cantares gallegos en 1863.\n\
                   14";
        let t = clean(raw);
        assert!(!t.contains("Boletín da Real Academia"), "{t}");
        assert!(t.contains("fala en Galicia e nalgunhas zonas"), "{t}");
        assert!(!t.contains("\n12") && !t.contains("14"), "{t}");
        assert_eq!(t.lines().count(), 3, "{t}");
        assert_eq!(clean("de\u{fb01}nición"), "definición");
    }

    #[test]
    fn rejoins_lines_of_a_paragraph() {
        // Tal como salía un PDF del Arxiu Municipal de Sant Feliu de Guíxols.
        let t = "Els Tallers d’Història: generant coneixement\n\
                 Ponència presentada a Barcelona el 9 de juliol de 2018 a les\n\
                 Sisenes Jornades Educació i Arxius.\n\
                 El passat curs 2016-2017 els Tallers d’Història van complir 30 anys d’existència\n\
                 ininterrompuda. Aquest servei pedagògic compta amb la participació fidelitzada dels 8\n\
                 centres educatius de la ciutat, des d’educació infantil fins a 4t d’ESO. Tradicionalment\n\
                 s’ha treballat en un equip multidisci-\n\
                 plinari.";
        let r = rejoin(t);
        let lines: Vec<&str> = r.lines().collect();
        assert_eq!(lines.len(), 3, "{r}");
        assert_eq!(lines[0], "Els Tallers d’Història: generant coneixement");
        assert!(
            lines[1].ends_with("a les Sisenes Jornades Educació i Arxius."),
            "{r}"
        );
        assert!(
            lines[2].contains("d’existència ininterrompuda. Aquest"),
            "{r}"
        );
        assert!(lines[2].contains("dels 8 centres"), "{r}");
        assert!(lines[2].ends_with("multidisciplinari."), "{r}");
    }

    #[test]
    fn not_a_pdf() {
        assert_eq!(raw_text(b"<html>"), None);
        assert_eq!(raw_text(b"%PDF-1.4 roto"), None);
    }

    #[test]
    fn page_numbers() {
        for s in ["12", "- 12 -", "Páxina 3", "Page 4 / 20", "p. 7"] {
            assert!(is_page_number(s), "{s}");
        }
        assert!(!is_page_number("1863 foi un ano"));
    }

    /// Un PDF mínimo escrito a mano: una página con una línea de texto.
    pub(crate) fn tiny_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn extracts_text_from_a_real_pdf() {
        let pdf = tiny_pdf("Ola mundo desde un PDF");
        let t = text(&pdf).expect("texto");
        assert!(t.contains("Ola mundo desde un PDF"), "{t:?}");
    }
}
