//! Contenido principal de una página: qué bloques son texto del documento y
//! cuáles son menús, pies, listas de enlaces o avisos.
//!
//! Inspirado en jusText (Pomikálek, 2011), simplificado y sin listas de
//! palabras por lengua:
//!
//! 1. **Malo** si está en un contenedor de accesorios (`nav`, `footer`,
//!    `aside`, clases como `menu`, `cookie`, `share`…) o si más de la mitad de
//!    sus caracteres son de enlaces. Excepción: un bloque muy largo y casi sin
//!    enlaces (`rescue_words`) cuenta como bueno aunque esté en un accesorio,
//!    porque en HTML mal cerrado la marca de accesorio se extiende de más.
//! 2. **Bueno** si tiene al menos `good_words` palabras, poca densidad de
//!    enlaces (< 0,2) y termina como una frase, o si es muy largo.
//! 3. **Corto** el resto (títulos, frases sueltas, pies de foto).
//! 4. Un bloque corto se queda si está entre dos buenos a menos de
//!    `max_gap` bloques (o es un título que precede a uno bueno); el resto se
//!    descarta.

use crate::extract::Block;

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub good_words: usize,
    pub long_words: usize,
    pub max_link_density_good: f64,
    pub max_link_density: f64,
    pub max_gap: usize,
    pub rescue_words: usize,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            good_words: 12,
            long_words: 40,
            max_link_density_good: 0.2,
            max_link_density: 0.5,
            max_gap: 2,
            rescue_words: 80,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Bad,
    Short,
    Good,
}

fn words(s: &str) -> usize {
    s.split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count()
}

fn ends_like_sentence(s: &str) -> bool {
    s.trim_end()
        .trim_end_matches(['"', '»', '”', '’', ')', '\''])
        .ends_with(['.', '!', '?', '…', ':', ';'])
}

fn classify(b: &Block, p: &Params) -> Class {
    let visible = b.text.chars().filter(|c| !c.is_whitespace()).count().max(1);
    let link_density = b.link_chars as f64 / visible as f64;
    let w = words(&b.text);
    if link_density > p.max_link_density {
        return Class::Bad;
    }
    if b.boilerplate {
        let rescue = w >= p.rescue_words && link_density < 0.1 && ends_like_sentence(&b.text);
        return if rescue { Class::Good } else { Class::Bad };
    }
    if link_density < p.max_link_density_good
        && (w >= p.long_words || (w >= p.good_words && ends_like_sentence(&b.text)))
    {
        return Class::Good;
    }
    Class::Short
}

/// Resultado: texto del contenido principal (un bloque por línea) y cuántos
/// bloques había y cuántos se quedaron.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub text: String,
    pub blocks: usize,
    pub kept: usize,
}

/// Por qué se queda o se descarta cada bloque: `bueno`, `contexto` (corto,
/// pero entre texto bueno), `corto`, `enlaces` o `accesorio`.
pub fn explain(blocks: &[Block], p: &Params) -> Vec<&'static str> {
    let class: Vec<Class> = blocks.iter().map(|b| classify(b, p)).collect();
    let keep = decide(blocks, &class, p);
    blocks
        .iter()
        .zip(class.iter().zip(&keep))
        .map(|(b, (c, &k))| match (c, k) {
            (Class::Good, _) => "bueno",
            (Class::Short, true) => "contexto",
            (Class::Short, false) => "corto",
            (Class::Bad, _) if b.boilerplate => "accesorio",
            (Class::Bad, _) => "enlaces",
        })
        .collect()
}

pub fn select(blocks: &[Block], p: &Params) -> Selection {
    let class: Vec<Class> = blocks.iter().map(|b| classify(b, p)).collect();
    let keep = decide(blocks, &class, p);
    let kept: Vec<&str> = blocks
        .iter()
        .zip(&keep)
        .filter(|(_, &k)| k)
        .map(|(b, _)| b.text.as_str())
        .collect();
    Selection {
        kept: kept.len(),
        text: kept.join("\n"),
        blocks: blocks.len(),
    }
}

fn decide(blocks: &[Block], class: &[Class], p: &Params) -> Vec<bool> {
    let good: Vec<usize> = (0..class.len())
        .filter(|&i| class[i] == Class::Good)
        .collect();

    let near_good_before = |i: usize| good.iter().any(|&g| g < i && i - g <= p.max_gap);
    let near_good_after = |i: usize| good.iter().any(|&g| g > i && g - i <= p.max_gap);

    (0..class.len())
        .map(|i| match class[i] {
            Class::Good => true,
            Class::Bad => false,
            Class::Short => {
                let after = near_good_after(i);
                // Título justo antes de texto, o bloque corto rodeado de texto.
                (blocks[i].heading && after) || (after && near_good_before(i))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::html_blocks;

    const PAGE: &str = r#"<html><body>
      <header><div class="site-menu"><a href="/">Inicio</a> <a href="/n">Noticias</a> <a href="/d">Deportes</a></div></header>
      <div id="cookie-banner">Usamos cookies para mejorar tu experiencia. Aceptar.</div>
      <article>
        <h1>El ayuntamiento aprueba el presupuesto</h1>
        <p>El pleno aprobó ayer por mayoría el presupuesto municipal para el próximo año, que crece un cinco por ciento.</p>
        <p>Foto: Archivo</p>
        <p>La partida más grande irá a transporte público, con nuevas líneas de autobús y la reforma de dos estaciones.</p>
        <p>Lee también: <a href="/x">Las obras del metro se retrasan otra vez</a></p>
      </article>
      <aside><p>Lo más leído: una lista de noticias que no son parte de este artículo y que se repite en todas las páginas.</p></aside>
      <footer><p>© 2026 Diario Ejemplo. Todos los derechos reservados. Aviso legal y política de privacidad del sitio.</p></footer>
    </body></html>"#;

    #[test]
    fn keeps_article_drops_chrome() {
        let (_, blocks) = html_blocks(PAGE);
        let s = select(&blocks, &Params::default());
        assert_eq!(
            s.text,
            "El ayuntamiento aprueba el presupuesto\n\
             El pleno aprobó ayer por mayoría el presupuesto municipal para el próximo año, que crece un cinco por ciento.\n\
             Foto: Archivo\n\
             La partida más grande irá a transporte público, con nuevas líneas de autobús y la reforma de dos estaciones."
        );
        assert!(s.kept < s.blocks);
    }

    #[test]
    fn link_lists_are_bad() {
        let (_, blocks) = html_blocks(
            "<ul><li><a href=a>Uno dos tres cuatro cinco seis siete ocho nueve diez once doce.</a></li></ul>",
        );
        assert_eq!(select(&blocks, &Params::default()).kept, 0);
    }

    #[test]
    fn page_without_good_blocks_is_empty() {
        let (_, blocks) = html_blocks("<p>Hola</p><p>Adiós</p>");
        assert_eq!(select(&blocks, &Params::default()).text, "");
    }
}
