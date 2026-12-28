//! Deduplicación aproximada con MinHash y LSH por bandas.
//!
//! Cada documento se reduce a sus *shingles* de `n` palabras normalizadas; la
//! firma son `bands * rows` mínimos de hashes con semillas distintas. Dos
//! documentos son candidatos si coinciden en todas las filas de alguna banda,
//! y se confirman si la fracción de mínimos iguales (estimación de Jaccard)
//! supera el umbral. Con 16 bandas de 8 filas, un par con Jaccard 0,8 es
//! candidato con probabilidad ≈ 0,9996 y uno con 0,5, ≈ 0,06.
//!
//! Todo es determinista: mismas entradas en el mismo orden, mismas decisiones.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub shingle: usize,
    pub bands: usize,
    pub rows: usize,
    pub threshold: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            shingle: 5,
            bands: 16,
            rows: 8,
            threshold: 0.8,
        }
    }
}

/// splitmix64: mezcla rápida y estable entre plataformas.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// FNV-1a de 64 bits.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Palabras en minúsculas, sin puntuación.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

pub fn signature(text: &str, p: &Params) -> Vec<u64> {
    let w = words(text);
    let k = p.bands * p.rows;
    let mut sig = vec![u64::MAX; k];
    if w.is_empty() {
        return sig;
    }
    let n = p.shingle.min(w.len()).max(1);
    for win in w.windows(n) {
        let h = fnv(win.join(" ").as_bytes());
        for (i, s) in sig.iter_mut().enumerate() {
            let v = mix(h ^ mix(i as u64 + 1));
            if v < *s {
                *s = v;
            }
        }
    }
    sig
}

pub fn similarity(a: &[u64], b: &[u64]) -> f64 {
    let same = a.iter().zip(b).filter(|(x, y)| x == y).count();
    same as f64 / a.len().max(1) as f64
}

/// Una clave por banda: los documentos que comparten la clave de alguna banda
/// son candidatos a duplicado.
pub fn band_keys(text: &str, p: &Params) -> Vec<u64> {
    band_keys_of(&signature(text, p), p)
}

fn band_keys_of(sig: &[u64], p: &Params) -> Vec<u64> {
    let r = p.rows;
    (0..p.bands)
        .map(|b| {
            sig[b * r..(b + 1) * r]
                .iter()
                .fold(b as u64, |acc, &v| mix(acc ^ v))
        })
        .collect()
}

/// Índice incremental: `insert` devuelve el id del documento ya visto del que
/// este es casi un duplicado, o lo guarda y devuelve `None`.
pub struct Index {
    params: Params,
    buckets: Vec<HashMap<u64, Vec<u32>>>,
    sigs: Vec<Vec<u64>>,
}

impl Index {
    pub fn new(params: Params) -> Self {
        Self {
            buckets: (0..params.bands).map(|_| HashMap::new()).collect(),
            sigs: Vec::new(),
            params,
        }
    }

    pub fn len(&self) -> usize {
        self.sigs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sigs.is_empty()
    }

    pub fn insert(&mut self, text: &str) -> Option<u32> {
        let sig = signature(text, &self.params);
        let keys = band_keys_of(&sig, &self.params);

        let mut best: Option<(u32, f64)> = None;
        for (b, key) in keys.iter().enumerate() {
            if let Some(ids) = self.buckets[b].get(key) {
                for &id in ids {
                    let s = similarity(&sig, &self.sigs[id as usize]);
                    if s >= self.params.threshold && best.map_or(true, |(_, bs)| s > bs) {
                        best = Some((id, s));
                    }
                }
            }
        }
        if let Some((id, _)) = best {
            return Some(id);
        }
        let id = self.sigs.len() as u32;
        for (b, key) in keys.into_iter().enumerate() {
            self.buckets[b].entry(key).or_default().push(id);
        }
        self.sigs.push(sig);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "En un lugar de la Mancha, de cuyo nombre no quiero acordarme, no ha mucho \
        tiempo que vivía un hidalgo de los de lanza en astillero, adarga antigua, rocín flaco \
        y galgo corredor. Una olla de algo más vaca que carnero, salpicón las más noches.";

    #[test]
    fn identical_and_near_duplicates_are_caught() {
        let mut idx = Index::new(Params::default());
        assert_eq!(idx.insert(A), None);
        assert_eq!(idx.insert(A), Some(0));
        let near = A.replace("salpicón las más noches.", "salpicón las más noches!");
        assert_eq!(idx.insert(&near), Some(0));
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn different_text_is_kept() {
        let mut idx = Index::new(Params::default());
        idx.insert(A);
        let other = "La Fontana de Oro era un café de Madrid donde se reunían los liberales \
            durante el Trienio, entre discursos encendidos, conspiraciones y tertulias.";
        assert_eq!(idx.insert(other), None);
        assert_eq!(idx.len(), 2);
    }

    #[test]
    fn deterministic_signature() {
        let p = Params::default();
        assert_eq!(signature(A, &p), signature(A, &p));
        assert!(similarity(&signature(A, &p), &signature("otra cosa", &p)) < 0.1);
    }
}
