//! Texto de Wikipedia para entrenar y medir el detector de idioma, leído en
//! streaming de los índices de CirrusSearch que publica Wikimedia:
//!
//! `https://dumps.wikimedia.org/other/cirrus_search_index/FECHA/index_name=XXwiki_content/XXwiki_content-FECHA-00000.json.bz2`
//!
//! Cada línea es un JSON; las de los artículos llevan el texto plano en
//! `text` (las líneas de acción del índice no lo llevan y se saltan). Solo se
//! lee el principio del primer trozo, lo que haga falta: la conexión se cierra
//! al tener los caracteres pedidos. Wikipedia es CC BY-SA 4.0.

use crate::remote::{Fetcher, ResumableReader};
use bzip2::read::MultiBzDecoder;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

pub const BASE: &str = "https://dumps.wikimedia.org/other/cirrus_search_index";

pub fn shard_url(lang: &str, date: &str) -> String {
    format!("{BASE}/{date}/index_name={lang}wiki_content/{lang}wiki_content-{date}-00000.json.bz2")
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Stats {
    pub train_docs: u64,
    pub train_chars: u64,
    pub test_docs: u64,
    pub short_units: u64,
}

/// Corta `s` en `max` caracteres como mucho, en el último espacio.
fn cut_words(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        None => s,
        Some((end, _)) => s[..end].rfind(' ').map_or(&s[..end], |sp| &s[..sp]),
    }
}

/// Una frase de 40 a 150 caracteres del texto, si la hay. Para chino y
/// japonés, 40 caracteres son ya una frase larga, pero se usa el mismo rango.
fn short_sentence(s: &str) -> Option<&str> {
    // También el punto de chino y japonés («。»): sin él, las «frases» de
    // esas Wikipedias eran trozos en inglés.
    s.split_inclusive(['.', '!', '?', '。', '！', '？'])
        .map(str::trim)
        .find(|f| (40..=150).contains(&f.chars().count()))
}

/// Lee artículos de `lines` y escribe en `out`:
/// - `LENGUA.txt`: un artículo por línea, hasta `train_chars` (entrenamiento).
/// - `LENGUA-doc.txt`: después, los primeros 400 caracteres de cada artículo,
///   separados por línea vacía, hasta `test_chars` (prueba por párrafo).
/// - `LENGUA-short.txt`: una frase de 40–150 caracteres de cada artículo de
///   prueba (prueba con texto corto).
///
/// Se saltan los artículos de menos de `min_chars` caracteres (300 como poco).
pub fn split_articles(
    lines: impl Iterator<Item = io::Result<String>>,
    lang: &str,
    out: &Path,
    train_chars: u64,
    test_chars: u64,
    min_chars: u64,
) -> io::Result<Stats> {
    let mut train = BufWriter::new(File::create(out.join(format!("{lang}.txt")))?);
    let mut doc = BufWriter::new(File::create(out.join(format!("{lang}-doc.txt")))?);
    let mut short = BufWriter::new(File::create(out.join(format!("{lang}-short.txt")))?);
    let mut st = Stats::default();
    let mut test_chars_done = 0u64;
    for line in lines {
        let line = line?;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let Some(text) = v.get("text").and_then(|t| t.as_str()) else {
            continue;
        };
        let text = text.trim();
        let n = text.chars().count() as u64;
        // Los esbozos creados por bots (especies, pueblos) son muy cortos y
        // casi todo nombres propios o latín: el sueco tiene miles y el modelo
        // aprendía el latín taxonómico como sueco.
        if n < min_chars.max(300) {
            continue;
        }
        if st.train_chars < train_chars {
            writeln!(train, "{}", text.replace('\n', " "))?;
            st.train_docs += 1;
            st.train_chars += n;
        } else if test_chars_done < test_chars {
            let unit = cut_words(text, 400);
            writeln!(doc, "{}\n", unit.replace('\n', " "))?;
            test_chars_done += unit.chars().count() as u64;
            st.test_docs += 1;
            if let Some(s) = short_sentence(text) {
                writeln!(short, "{s}\n")?;
                st.short_units += 1;
            }
        } else {
            break;
        }
    }
    train.flush()?;
    doc.flush()?;
    short.flush()?;
    Ok(st)
}

/// Descarga en streaming el principio del primer trozo de `lang` y lo reparte
/// con [`split_articles`].
pub fn fetch(
    lang: &str,
    date: &str,
    out: &Path,
    train_chars: u64,
    test_chars: u64,
    min_chars: u64,
    fetcher: Arc<Fetcher>,
) -> io::Result<Stats> {
    let url = shard_url(lang, date);
    let reader = ResumableReader::new(fetcher, &url);
    let lines =
        BufReader::with_capacity(1 << 20, MultiBzDecoder::new(BufReader::new(reader))).lines();
    split_articles(lines, lang, out, train_chars, test_chars, min_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_shape() {
        assert_eq!(
            shard_url("ca", "20261220"),
            "https://dumps.wikimedia.org/other/cirrus_search_index/20261220/index_name=cawiki_content/cawiki_content-20261220-00000.json.bz2"
        );
    }

    #[test]
    fn splits_train_and_test_and_skips_index_lines() {
        let d = std::env::temp_dir().join(format!("ac-wiki-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let art = |i: usize| {
            format!(
                "{{\"title\":\"T{i}\",\"text\":\"Frase número {i} del artículo, que habla de cosas. {}\"}}",
                "Más texto para que el artículo sea largo de verdad. ".repeat(8)
            )
        };
        let mut lines = Vec::new();
        for i in 0..10 {
            lines.push(Ok("{\"index\":{\"_id\":\"1\"}}".to_string()));
            lines.push(Ok(art(i)));
        }
        lines.push(Ok("{\"text\":\"corto\"}".to_string()));
        let st = split_articles(lines.into_iter(), "es", &d, 1500, 1000, 0).unwrap();
        assert!(st.train_docs >= 3 && st.test_docs >= 2, "{st:?}");
        assert_eq!(st.short_units, st.test_docs);
        let doc = std::fs::read_to_string(d.join("es-doc.txt")).unwrap();
        assert!(doc.contains("\n\n"));
        assert!(doc.split("\n\n").all(|u| u.trim().chars().count() <= 400));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn cjk_sentences() {
        let zh = "费雷特是法国东北部的一个市镇，位于大东部大区上莱茵省，隶属于阿尔特基什区，其市镇面积为十平方公里，人口约八百人，以葡萄酒和古老的城堡闻名于世。另一句。";
        let s = short_sentence(zh).unwrap();
        assert!(s.ends_with('。') && s.starts_with('费'));
    }

    #[test]
    fn bz2_stream() {
        use bzip2::write::BzEncoder;
        let mut e = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        e.write_all(b"{\"text\":\"hola\"}\n").unwrap();
        let data = e.finish().unwrap();
        let lines: Vec<String> = BufReader::new(MultiBzDecoder::new(&data[..]))
            .lines()
            .map(Result::unwrap)
            .collect();
        assert_eq!(lines, ["{\"text\":\"hola\"}"]);
    }
}
