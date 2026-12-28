//! Filtros de calidad por reglas, adaptados de los de Gopher (Rae et al., 2021)
//! y C4 a varias lenguas. Cada regla tiene un nombre para el informe.
//!
//! | Regla | Descarta si |
//! |---|---|
//! | `words` | menos de 50 palabras o más de 100 000 |
//! | `word_length` | longitud media de palabra fuera de 3–10 |
//! | `symbols` | más de 0,1 `#` o `…` por palabra |
//! | `bullets` | más del 90 % de líneas empiezan por viñeta |
//! | `ellipsis` | más del 30 % de líneas acaban en `...` o `…` |
//! | `alpha_words` | menos del 80 % de palabras tienen alguna letra |
//! | `stopwords` | menos de 2 palabras vacías distintas de la lengua |
//! | `letters` | menos del 60 % de letras entre los caracteres visibles |
//! | `repeated_lines` | más del 30 % de líneas repetidas |
//!
//! La regla de palabras vacías es la que más limpia (listas de productos,
//! tablas, texto generado a trozos) y la que depende de la lengua: con lengua
//! detectada se usa su lista; sin ella, la unión de todas.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub min_words: usize,
    pub max_words: usize,
    pub min_mean_word: f64,
    pub max_mean_word: f64,
    pub max_symbol_ratio: f64,
    pub max_bullet_lines: f64,
    pub max_ellipsis_lines: f64,
    pub min_alpha_words: f64,
    pub min_stopwords: usize,
    pub min_letter_ratio: f64,
    pub max_dup_line_ratio: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            min_words: 50,
            max_words: 100_000,
            min_mean_word: 3.0,
            max_mean_word: 10.0,
            max_symbol_ratio: 0.1,
            max_bullet_lines: 0.9,
            max_ellipsis_lines: 0.3,
            min_alpha_words: 0.8,
            min_stopwords: 2,
            min_letter_ratio: 0.6,
            max_dup_line_ratio: 0.3,
        }
    }
}

/// Palabras vacías muy frecuentes por lengua (las que casi todo texto en
/// prosa tiene). Listas propias, cortas a propósito.
pub fn stopwords(lang: &str) -> &'static [&'static str] {
    match lang {
        "es" => &[
            "de", "la", "que", "el", "en", "y", "a", "los", "se", "del", "las", "un", "por", "con",
            "no", "una", "su", "para", "es", "al", "lo", "como", "más", "pero", "sus", "le",
        ],
        "en" => &[
            "the", "be", "to", "of", "and", "that", "have", "with", "this", "is", "was", "for",
            "it", "on", "are", "as", "by", "from", "at", "not", "but", "or", "an", "they",
        ],
        "pt" => &[
            "de", "a", "o", "que", "e", "do", "da", "em", "um", "para", "com", "não", "uma", "os",
            "no", "se", "na", "por", "mais", "as", "dos", "como", "mas", "ao", "das", "é",
        ],
        "ca" => &[
            "de", "la", "el", "i", "que", "a", "en", "les", "els", "per", "amb", "un", "una",
            "del", "es", "no", "va", "al", "són", "més", "però", "com", "seu", "és",
        ],
        "fr" => &[
            "de", "la", "le", "et", "les", "des", "en", "un", "du", "une", "que", "est", "pour",
            "qui", "dans", "par", "plus", "pas", "au", "sur", "ne", "se", "ce", "il", "avec",
        ],
        "it" => &[
            "di", "e", "il", "la", "che", "a", "per", "in", "un", "è", "non", "una", "del",
            "della", "con", "si", "le", "da", "i", "al", "come", "ma", "più", "sono", "gli",
        ],
        _ => &[],
    }
}

const LANGS: &[&str] = &["es", "en", "pt", "ca", "fr", "it"];

/// `Ok(())` si pasa todas las reglas; si no, el nombre de la primera que falla.
pub fn check(text: &str, lang: Option<&str>, p: &Params) -> Result<(), &'static str> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < p.min_words || words.len() > p.max_words {
        return Err("words");
    }

    let core: Vec<&str> = words
        .iter()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let mean =
        core.iter().map(|w| w.chars().count()).sum::<usize>() as f64 / core.len().max(1) as f64;
    if mean < p.min_mean_word || mean > p.max_mean_word {
        return Err("word_length");
    }

    let symbols =
        text.matches('#').count() + text.matches('…').count() + text.matches("...").count();
    if symbols as f64 > p.max_symbol_ratio * words.len() as f64 {
        return Err("symbols");
    }

    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let nl = lines.len().max(1) as f64;
    let bullets = lines
        .iter()
        .filter(|l| l.starts_with(['•', '·', '-', '*', '–', '►', '▪', '●']))
        .count();
    if bullets as f64 > p.max_bullet_lines * nl {
        return Err("bullets");
    }
    let ellipsis = lines
        .iter()
        .filter(|l| l.ends_with("...") || l.ends_with('…'))
        .count();
    if ellipsis as f64 > p.max_ellipsis_lines * nl {
        return Err("ellipsis");
    }

    let alpha = words
        .iter()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .count();
    if (alpha as f64) < p.min_alpha_words * words.len() as f64 {
        return Err("alpha_words");
    }

    let lower: HashSet<String> = core.iter().map(|w| w.to_lowercase()).collect();
    let list: Vec<&str> = match lang {
        Some(l) if !stopwords(l).is_empty() => stopwords(l).to_vec(),
        _ => LANGS
            .iter()
            .flat_map(|l| stopwords(l).iter().copied())
            .collect(),
    };
    let found = list
        .iter()
        .filter(|s| lower.contains(**s))
        .collect::<HashSet<_>>()
        .len();
    if found < p.min_stopwords {
        return Err("stopwords");
    }

    let (mut letters, mut visible) = (0usize, 0usize);
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        visible += 1;
        if c.is_alphabetic() {
            letters += 1;
        }
    }
    if (letters as f64) < p.min_letter_ratio * visible.max(1) as f64 {
        return Err("letters");
    }

    let unique: HashSet<&str> = lines.iter().copied().collect();
    if (lines.len() - unique.len()) as f64 > p.max_dup_line_ratio * nl {
        return Err("repeated_lines");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROSA: &str = "El pleno del ayuntamiento aprobó ayer por mayoría el presupuesto \
        municipal para el próximo año. La partida más grande irá al transporte público, con \
        nuevas líneas de autobús y la reforma de dos estaciones del centro. Los grupos de la \
        oposición votaron en contra porque, según dijeron, las inversiones en los barrios del \
        sur siguen siendo insuficientes y llegan tarde. El alcalde respondió que las obras \
        empezarán en primavera y que habrá un calendario público para seguirlas.";

    #[test]
    fn prose_passes() {
        assert_eq!(check(PROSA, Some("es"), &Params::default()), Ok(()));
        assert_eq!(check(PROSA, None, &Params::default()), Ok(()));
    }

    #[test]
    fn short_text_fails() {
        assert_eq!(check("Hola mundo", None, &Params::default()), Err("words"));
    }

    #[test]
    fn product_list_fails_on_stopwords() {
        let list = (0..60)
            .map(|i| format!("Zapatilla Runner{i} talla 42 negro"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            check(&list, Some("es"), &Params::default()),
            Err("stopwords")
        );
    }

    #[test]
    fn bullets_and_ellipsis() {
        let bullets = (0..60)
            .map(|_| "- la casa grande del pueblo antiguo")
            .collect::<Vec<_>>()
            .join("\n");
        let p = Params {
            max_dup_line_ratio: 1.0,
            ..Params::default()
        };
        assert_eq!(check(&bullets, None, &p), Err("bullets"));
        let ell = (0..60)
            .map(|i| format!("Leer más sobre la noticia número {i} del día..."))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(check(&ell, None, &Params::default()), Err("symbols"));
    }

    #[test]
    fn numbers_fail() {
        let t = (0..80)
            .map(|i| format!("{i} {} €", i * 3))
            .collect::<Vec<_>>()
            .join(" ")
            + " de la el";
        assert!(check(&t, None, &Params::default()).is_err());
    }
}
