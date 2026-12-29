//! Filtros de calidad por reglas, adaptados de los de Gopher (Rae et al., 2021)
//! y C4 a varias lenguas. Cada regla tiene un nombre para el informe.
//!
//! | Regla | Descarta si |
//! |---|---|
//! | `placeholder` | texto de relleno: «lorem ipsum» o 3 palabras de su latín |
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
        "gl" => &[
            "de", "a", "o", "que", "e", "do", "da", "en", "un", "para", "con", "non", "unha", "os",
            "no", "se", "na", "por", "máis", "as", "dos", "como", "pero", "ao", "das", "é", "ou",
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

const LANGS: &[&str] = &["es", "en", "pt", "ca", "gl", "fr", "it"];

/// Palabras del latín de relleno («lorem ipsum…») que casi no aparecen en
/// texto real. Tres distintas bastan para tomar la página por una plantilla.
const LOREM: &[&str] = &[
    "consectetur",
    "adipiscing",
    "adipisicing",
    "eiusmod",
    "tempor",
    "incididunt",
    "vivamus",
    "pellentesque",
    "vestibulum",
    "curabitur",
    "fusce",
    "aenean",
    "nullam",
    "phasellus",
    "maecenas",
    "praesent",
    "suspendisse",
    "mauris",
    "donec",
    "proin",
    "efficitur",
    "dignissim",
    "rhoncus",
    "ullamcorper",
    "lobortis",
    "faucibus",
];

/// ¿Es texto de relleno? «lorem ipsum» en cualquier sitio (la regla de C4), o
/// al menos 3 palabras distintas de [`LOREM`].
pub fn is_placeholder(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("lorem ipsum") {
        return true;
    }
    let found: HashSet<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| LOREM.contains(w))
        .collect();
    found.len() >= 3
}

/// Avisos que aparecen dentro de páginas buenas y no son parte del texto:
/// JavaScript, cookies y derechos reservados, en las lenguas de C2. Cada
/// patrón son trozos que deben aparecer todos en la línea (en minúsculas), y
/// cada trozo al principio de una palabra: `activ` encaja con «activa» o
/// «activez», no con «interactivité».
const NOTICE: &[&[&str]] = &[
    &["javascript", "enable"],
    &["javascript", "activ"],
    &["javascript", "habilit"],
    &["javascript", "ative"],
    &["javascript", "attiva"],
    &["javascript", "abilita"],
    &["javascript", "désactivé"],
    &["javascript", "desactivado"],
    &["javascript", "disabled"],
    &["javascript", "is required"],
    &["we use cookies"],
    &["uses cookies"],
    &["usamos cookies"],
    &["utilizamos cookies"],
    &["utiliza cookies"],
    &["utilitza galetes"],
    &["usa cookies"],
    &["nous utilisons des cookies"],
    &["utilise des cookies"],
    &["utilizziamo i cookie"],
    &["utilizza cookie"],
    &["accept", "cookies"],
    &["aceptar", "cookies"],
    &["all rights reserved"],
    &["todos los derechos reservados"],
    &["todos os direitos reservados"],
    &["tots els drets reservats"],
    &["tous droits réservés"],
    &["tutti i diritti riservati"],
];

/// ¿Aparece `part` en `s` empezando una palabra?
fn starts_word(s: &str, part: &str) -> bool {
    s.match_indices(part).any(|(i, _)| {
        s[..i]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_alphanumeric())
    })
}

/// Quita las líneas cortas (menos de 40 palabras) que son avisos de
/// [`NOTICE`]. Devuelve el texto limpio y cuántas líneas se quitaron.
pub fn strip_notices(text: &str) -> (String, usize) {
    let mut removed = 0;
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| {
            if line.split_whitespace().count() >= 40 {
                return true;
            }
            let lower = line.to_lowercase();
            let notice = NOTICE
                .iter()
                .any(|parts| parts.iter().all(|p| starts_word(&lower, p)));
            if notice {
                removed += 1;
            }
            !notice
        })
        .collect();
    (kept.join("\n"), removed)
}

/// `Ok(())` si pasa todas las reglas; si no, el nombre de la primera que falla.
pub fn check(text: &str, lang: Option<&str>, p: &Params) -> Result<(), &'static str> {
    if is_placeholder(text) {
        return Err("placeholder");
    }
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
    fn galician_prose_passes() {
        let gl = "A biblioteca municipal abriu onte as súas portas despois de varios meses de obras. \
                  Os veciños do barrio puideron percorrer as novas salas de lectura, o arquivo histórico \
                  e o espazo dedicado aos máis pequenos, onde se organizarán obradoiros todas as semanas. \
                  A directora explicou que o edificio conserva a fachada orixinal e que a reforma \
                  mellorou a luz natural de todas as plantas, algo que os lectores levaban anos pedindo. \
                  Tamén anunciou un ciclo de conferencias sobre a historia da cidade para a primavera.";
        assert_eq!(check(gl, Some("gl"), &Params::default()), Ok(()));
    }

    #[test]
    fn placeholder_text_fails() {
        let lorem = format!("{PROSA} Lorem ipsum dolor sit amet.");
        assert_eq!(
            check(&lorem, Some("es"), &Params::default()),
            Err("placeholder")
        );
        // La plantilla de la prueba real con Common Crawl (lang="es").
        let plantilla = format!(
            "{PROSA} Proin ac orci vel dui rhoncus dignissim. Vivamus purus sapien, efficitur at mollis."
        );
        assert_eq!(
            check(&plantilla, Some("es"), &Params::default()),
            Err("placeholder")
        );
        // Una palabra suelta no basta: «tempor» o «Mauris» salen en texto real.
        let real = format!("{PROSA} El grupo Mauris tocó en el festival.");
        assert_eq!(check(&real, Some("es"), &Params::default()), Ok(()));
    }

    #[test]
    fn notices_are_stripped() {
        let t = "Texto del artículo con su contenido.\n\
                 Utilizamos cookies propias y de terceros para mejorar tu experiencia.\n\
                 Please enable JavaScript to view the comments.\n\
                 Segundo párrafo del artículo.\n\
                 © 2026 Diario. Todos los derechos reservados.";
        let (clean, n) = strip_notices(t);
        assert_eq!(n, 3);
        assert_eq!(
            clean,
            "Texto del artículo con su contenido.\nSegundo párrafo del artículo."
        );
        // «activ» dentro de «interactivité» no cuenta (caso real de Common Crawl).
        let fr = "Animations et interactivité : utilisation de JavaScript pour les menus.";
        assert_eq!(strip_notices(fr).1, 0);
        assert_eq!(
            strip_notices("Activez JavaScript pour voir les commentaires.").1,
            1
        );
        // Una línea larga que habla de cookies no es un aviso.
        let largo = format!(
            "Las galletas, que en inglés se llaman cookies y que usamos cookies como ejemplo, {}",
            "son un dulce muy antiguo y popular en todo el mundo ".repeat(5)
        );
        assert_eq!(strip_notices(&largo).1, 0);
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
