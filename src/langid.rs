//! Identificación de idioma propia: Bayes ingenuo multinomial sobre n-gramas
//! de caracteres (1 a 4), con los n-gramas resumidos por hash en un número
//! fijo de casillas. Se entrena con texto de cada lengua (Wikipedia, libros de
//! dominio público…), sin modelos de terceros.
//!
//! Formato del modelo (`.alid`, little-endian):
//! `ALID` · versión u32 · casillas u32 · lenguas u32 ·
//! por lengua: longitud u32 + nombre UTF-8 · por lengua: total u64 + casillas × u32.

use std::io::{self, Read, Write};

const MAGIC: &[u8; 4] = b"ALID";
const VERSION: u32 = 1;
pub const DEFAULT_BUCKETS: u32 = 1 << 18;
const MAX_N: usize = 4;
/// Suavizado aditivo. Con 0,5 una lengua con poco texto (5 000 caracteres de
/// catalán frente a 2 M de las demás) quedaba aplanada y no ganaba nunca; con
/// 0,05 se reconoce (ver docs/DESIGN.md).
const ALPHA: f64 = 0.05;
/// Caracteres que se miran por documento: más no cambia el resultado.
pub const MAX_CHARS: usize = 4000;

fn fnv(h0: u64, c: char) -> u64 {
    let mut h = h0;
    let mut buf = [0u8; 4];
    for &b in c.encode_utf8(&mut buf).as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Casillas de los n-gramas de `text`. Letras en minúsculas; todo lo que no es
/// letra (dígitos, puntuación, espacios) cuenta como un único espacio.
fn features(text: &str, buckets: u32, mut f: impl FnMut(usize)) {
    let mut win: [char; MAX_N] = [' '; MAX_N];
    let mut filled = 1; // empieza tras un espacio
    let mut prev_space = true;
    for c in text.chars().take(MAX_CHARS) {
        let c = if c.is_alphabetic() {
            c.to_lowercase().next().unwrap_or(c)
        } else {
            ' '
        };
        if c == ' ' && prev_space {
            continue;
        }
        prev_space = c == ' ';
        win.rotate_left(1);
        win[MAX_N - 1] = c;
        filled = (filled + 1).min(MAX_N);
        for n in 1..=filled {
            if n == 1 && c == ' ' {
                continue; // el espacio solo no informa
            }
            let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ n as u64;
            for &ch in &win[MAX_N - n..] {
                h = fnv(h, ch);
            }
            f((h % buckets as u64) as usize);
        }
    }
}

/// Recuentos durante el entrenamiento.
pub struct Trainer {
    buckets: u32,
    langs: Vec<String>,
    counts: Vec<Vec<u32>>,
    totals: Vec<u64>,
}

impl Trainer {
    pub fn new(buckets: u32) -> Self {
        Self {
            buckets,
            langs: Vec::new(),
            counts: Vec::new(),
            totals: Vec::new(),
        }
    }

    pub fn add(&mut self, lang: &str, text: &str) {
        let i = match self.langs.iter().position(|l| l == lang) {
            Some(i) => i,
            None => {
                self.langs.push(lang.to_string());
                self.counts.push(vec![0; self.buckets as usize]);
                self.totals.push(0);
                self.langs.len() - 1
            }
        };
        let (counts, total) = (&mut self.counts[i], &mut self.totals[i]);
        // Por trozos, para que MAX_CHARS no corte textos de entrenamiento largos.
        let mut chunk = String::new();
        for line in text.lines() {
            chunk.push_str(line);
            chunk.push(' ');
            if chunk.len() >= MAX_CHARS {
                features(&chunk, self.buckets, |b| {
                    counts[b] = counts[b].saturating_add(1);
                    *total += 1;
                });
                chunk.clear();
            }
        }
        features(&chunk, self.buckets, |b| {
            counts[b] = counts[b].saturating_add(1);
            *total += 1;
        });
    }

    pub fn finish(self) -> Model {
        Model::from_counts(self.buckets, self.langs, self.counts, self.totals)
    }
}

pub struct Model {
    buckets: u32,
    langs: Vec<String>,
    counts: Vec<Vec<u32>>,
    totals: Vec<u64>,
    /// log P(casilla | lengua), [lengua][casilla].
    logp: Vec<Vec<f32>>,
    /// Entropía de cada lengua, en nats por n-grama: lo que cuesta de media
    /// un n-grama de su propio texto.
    entropy: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Guess {
    pub lang: String,
    /// Ventaja media por n-grama, en nats, sobre la segunda lengua. Cerca de 0:
    /// texto ambiguo, mezclado o demasiado corto.
    pub margin: f64,
    pub second: Option<String>,
    /// Log-verosimilitud media por n-grama en la lengua elegida más su
    /// entropía, en nats: cerca de 0 o positivo si el texto se parece a esa
    /// lengua como su propio texto de entrenamiento; muy negativo si es de una
    /// lengua que el modelo no tiene, aunque gane alguna por margen.
    pub fit: f64,
}

impl Model {
    fn from_counts(
        buckets: u32,
        langs: Vec<String>,
        counts: Vec<Vec<u32>>,
        totals: Vec<u64>,
    ) -> Self {
        let logp = counts
            .iter()
            .zip(&totals)
            .map(|(c, &t)| {
                let denom = (t as f64 + ALPHA * buckets as f64).ln();
                c.iter()
                    .map(|&x| ((x as f64 + ALPHA).ln() - denom) as f32)
                    .collect()
            })
            .collect::<Vec<Vec<f32>>>();
        let entropy = counts
            .iter()
            .zip(&totals)
            .zip(&logp)
            .map(|((c, &t), lp)| {
                let t = t.max(1) as f64;
                -c.iter()
                    .zip(lp)
                    .filter(|(&x, _)| x > 0)
                    .map(|(&x, &l)| x as f64 / t * l as f64)
                    .sum::<f64>()
            })
            .collect();
        Self {
            buckets,
            langs,
            counts,
            totals,
            logp,
            entropy,
        }
    }

    pub fn langs(&self) -> &[String] {
        &self.langs
    }

    /// `None` si el texto no tiene letras o el modelo no tiene lenguas.
    pub fn guess(&self, text: &str) -> Option<Guess> {
        if self.langs.is_empty() {
            return None;
        }
        let mut score = vec![0f64; self.langs.len()];
        let mut n = 0usize;
        features(text, self.buckets, |b| {
            n += 1;
            for (s, lp) in score.iter_mut().zip(&self.logp) {
                *s += lp[b] as f64;
            }
        });
        if n == 0 {
            return None;
        }
        let mut order: Vec<usize> = (0..score.len()).collect();
        order.sort_by(|&a, &b| score[b].total_cmp(&score[a]));
        let best = order[0];
        let (margin, second) = match order.get(1) {
            Some(&s) => (
                (score[best] - score[s]) / n as f64,
                Some(self.langs[s].clone()),
            ),
            None => (f64::INFINITY, None),
        };
        Some(Guess {
            lang: self.langs[best].clone(),
            margin,
            second,
            fit: score[best] / n as f64 + self.entropy[best],
        })
    }

    pub fn save(&self, w: &mut impl Write) -> io::Result<()> {
        w.write_all(MAGIC)?;
        for v in [VERSION, self.buckets, self.langs.len() as u32] {
            w.write_all(&v.to_le_bytes())?;
        }
        for l in &self.langs {
            w.write_all(&(l.len() as u32).to_le_bytes())?;
            w.write_all(l.as_bytes())?;
        }
        for (c, t) in self.counts.iter().zip(&self.totals) {
            w.write_all(&t.to_le_bytes())?;
            let mut buf = Vec::with_capacity(c.len() * 4);
            for x in c {
                buf.extend_from_slice(&x.to_le_bytes());
            }
            w.write_all(&buf)?;
        }
        Ok(())
    }

    pub fn load(r: &mut impl Read) -> io::Result<Self> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(bad("no es un modelo de idioma de Auralis-Crawl"));
        }
        let mut u32s = [0u32; 3];
        for v in &mut u32s {
            let mut b = [0u8; 4];
            r.read_exact(&mut b)?;
            *v = u32::from_le_bytes(b);
        }
        let [version, buckets, n] = u32s;
        if version != VERSION {
            return Err(bad("versión de modelo no soportada"));
        }
        if buckets == 0 || buckets > 1 << 24 || n > 1000 {
            return Err(bad("cabecera de modelo fuera de rango"));
        }
        let mut langs = Vec::new();
        for _ in 0..n {
            let mut b = [0u8; 4];
            r.read_exact(&mut b)?;
            let len = u32::from_le_bytes(b) as usize;
            if len > 64 {
                return Err(bad("nombre de lengua demasiado largo"));
            }
            let mut s = vec![0u8; len];
            r.read_exact(&mut s)?;
            langs.push(String::from_utf8(s).map_err(|_| bad("nombre no UTF-8"))?);
        }
        let mut counts = Vec::new();
        let mut totals = Vec::new();
        for _ in 0..n {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            totals.push(u64::from_le_bytes(b));
            let mut raw = vec![0u8; buckets as usize * 4];
            r.read_exact(&mut raw)?;
            counts.push(
                raw.chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
            );
        }
        Ok(Self::from_counts(buckets, langs, counts, totals))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ES: &str = "El ayuntamiento aprobó ayer el presupuesto para el próximo año. \
        Los vecinos pidieron más parques y mejores autobuses, y el alcalde prometió \
        que las obras empezarán en primavera. También se habló de la limpieza de las calles.";
    const PT: &str = "A câmara municipal aprovou ontem o orçamento para o próximo ano. \
        Os moradores pediram mais parques e melhores autocarros, e o presidente prometeu \
        que as obras começarão na primavera. Também se falou da limpeza das ruas.";
    const CA: &str = "L'ajuntament va aprovar ahir el pressupost per a l'any vinent. \
        Els veïns van demanar més parcs i millors autobusos, i l'alcalde va prometre \
        que les obres començaran a la primavera. També es va parlar de la neteja dels carrers.";

    fn model() -> Model {
        let mut t = Trainer::new(1 << 14);
        t.add("es", ES);
        t.add("pt", PT);
        t.add("ca", CA);
        t.finish()
    }

    #[test]
    fn tells_close_languages_apart() {
        let m = model();
        let g = |s: &str| m.guess(s).unwrap().lang;
        assert_eq!(g("Los vecinos quieren más autobuses en las calles"), "es");
        assert_eq!(g("Os moradores querem mais autocarros nas ruas"), "pt");
        assert_eq!(g("Els veïns volen més autobusos als carrers"), "ca");
    }

    #[test]
    fn no_letters_no_guess() {
        assert!(model().guess("1234 !!! ---").is_none());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let m = model();
        let mut buf = Vec::new();
        m.save(&mut buf).unwrap();
        let back = Model::load(&mut &buf[..]).unwrap();
        assert_eq!(back.langs(), m.langs());
        let s = "melhores autocarros";
        assert_eq!(back.guess(s), m.guess(s));
    }

    #[test]
    fn rejects_other_files() {
        assert!(Model::load(&mut &b"PK\x03\x04xxxxxxxxxxxx"[..]).is_err());
    }
}
