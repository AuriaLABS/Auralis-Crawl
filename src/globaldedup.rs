//! Deduplicación global de lo que deja [`crate::batch`]: todos los
//! documentos de todos los WARC, en uno o varios directorios de trabajo.
//!
//! 1. Se numeran los documentos en un orden fijo: directorios en el orden
//!    dado (el primero tiene prioridad) y, dentro de cada uno, ficheros por
//!    nombre.
//! 2. Banda a banda, se leen las claves de esa banda de todos los `.sig` y
//!    se unen (union-find) los documentos que comparten clave. Solo hay en
//!    memoria la tabla de una banda: unos 16 bytes por documento, más 4 del
//!    union-find.
//! 3. De cada grupo se queda el documento con el número más bajo, es decir,
//!    el primero en el orden fijo.
//! 4. Se vuelven a leer los `.jsonl` y se escriben los que se quedan.
//!
//! Los directorios de referencia (`reference`, de [`crate::textsig`]) van
//! antes que todos y solo aportan sus firmas: sus documentos no se escriben,
//! pero los de los demás que se les parezcan se quitan. Así se añade una
//! fuente nueva a un corpus ya construido sin tocarlo.
//!
//! Como en FineWeb, dos documentos que comparten una banda se consideran
//! duplicados sin comparar las firmas completas: con 16 bandas de 8 filas, un
//! par con Jaccard 0,8 lo es con probabilidad ≈ 0,9996 y uno con 0,5,
//! ≈ 0,06.

use crate::batch;
use crate::shards::ShardWriter;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

struct UnionFind(Vec<u32>);

impl UnionFind {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[x as usize];
            self.0[x as usize] = self.0[p as usize];
            x = p;
        }
        x
    }

    /// La raíz es siempre el número más bajo del grupo.
    fn union(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0[hi as usize] = lo;
        }
    }
}

/// Un fichero terminado de un directorio de trabajo.
#[derive(Debug, Clone)]
pub struct Part {
    pub jsonl: PathBuf,
    pub sig: PathBuf,
    pub docs: u64,
}

/// Ficheros terminados (con `.done`) de cada directorio, en orden.
pub fn parts(dirs: &[PathBuf]) -> io::Result<Vec<Part>> {
    let mut out = Vec::new();
    for dir in dirs {
        let mut stems: Vec<String> = fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".done"))
                    .map(str::to_string)
            })
            .collect();
        stems.sort();
        for s in stems {
            let sig = dir.join(format!("{s}.sig"));
            let (_, docs) = batch::read_sig_header(&sig)?;
            out.push(Part {
                jsonl: dir.join(format!("{s}.jsonl")),
                sig,
                docs,
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub files: usize,
    /// Documentos de los directorios de referencia.
    pub reference_docs: u64,
    /// Documentos de los demás directorios.
    pub docs: u64,
    pub kept: u64,
    pub removed: u64,
    /// Documentos de sitios con reserva de minería de textos y datos
    /// (`exclude`), que no se escriben.
    pub excluded: u64,
    /// Líneas quitadas por repetirse en varias páginas del mismo sitio
    /// (avisos de cookies, pies, menús), y documentos que se quedaron sin
    /// texto suficiente al quitarlas.
    pub repeated_lines: u64,
    pub emptied: u64,
}

/// Opciones de escritura de [`run_with`].
#[derive(Debug, Clone, Default)]
pub struct WriteOpts {
    /// Hosts cuyos documentos no se escriben (reservas de TDM).
    pub exclude: HashSet<String>,
    /// Si es mayor que 0, se quitan las líneas que salen en al menos tantos
    /// documentos del mismo fichero de trabajo (un WARC es de un solo sitio).
    pub repeated_lines: u32,
}

/// Mínimo de caracteres que deja a un documento tras quitarle las líneas
/// repetidas; con menos, no se escribe.
const MIN_CHARS_AFTER_STRIP: usize = 200;

fn line_key(l: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    l.trim().hash(&mut h);
    h.finish()
}

/// Cuántos documentos de un fichero tienen cada línea (una vez por documento).
fn line_counts(path: &Path) -> io::Result<HashMap<u64, u32>> {
    let mut counts: HashMap<u64, u32> = HashMap::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let text = v["text"].as_str().unwrap_or_default();
        let keys: HashSet<u64> = text
            .split('\n')
            .filter(|l| !l.trim().is_empty())
            .map(line_key)
            .collect();
        for k in keys {
            *counts.entry(k).or_default() += 1;
        }
    }
    Ok(counts)
}

/// Decide qué documentos se quedan. `keep[i]` para el documento `i` en el
/// orden de `parts`.
pub fn decide(parts: &[Part]) -> io::Result<Vec<bool>> {
    let total: u64 = parts.iter().map(|p| p.docs).sum();
    if total > u32::MAX as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "más de 4 294 967 295 documentos: hay que repartir la deduplicación",
        ));
    }
    let bands = match parts.first() {
        Some(p) => batch::read_sig_header(&p.sig)?.0,
        None => return Ok(Vec::new()),
    };
    for p in parts {
        if batch::read_sig_header(&p.sig)?.0 != bands {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}: otro número de bandas", p.sig.display()),
            ));
        }
    }
    let mut uf = UnionFind((0..total as u32).collect());
    for band in 0..bands {
        let mut first: HashMap<u64, u32> = HashMap::with_capacity(total as usize);
        let mut id = 0u32;
        for p in parts {
            for key in batch::read_sig_band(&p.sig, band)? {
                match first.get(&key) {
                    Some(&f) => uf.union(f, id),
                    None => {
                        first.insert(key, id);
                    }
                }
                id += 1;
            }
        }
    }
    Ok((0..total as u32).map(|i| uf.find(i) == i).collect())
}

/// Deduplica y escribe los documentos que se quedan: como shards de Auralis
/// (`shards`) y/o como JSONL con su procedencia (`jsonl`).
pub fn run(
    dirs: &[PathBuf],
    shards: Option<(&Path, usize)>,
    jsonl: Option<&Path>,
) -> io::Result<Report> {
    run_against(&[], dirs, shards, jsonl)
}

/// Como [`run`], con los directorios `reference` delante: tienen prioridad y
/// no se escriben.
pub fn run_against(
    reference: &[PathBuf],
    dirs: &[PathBuf],
    shards: Option<(&Path, usize)>,
    jsonl: Option<&Path>,
) -> io::Result<Report> {
    run_excluding(reference, dirs, shards, jsonl, &HashSet::new())
}

/// Como [`run_against`], sin escribir los documentos de los hosts de
/// `exclude` (sitios con reserva de TDM, de `reservas.tsv`). Cuentan igual
/// para la deduplicación: sus copias en otros sitios también se quitan.
pub fn run_excluding(
    reference: &[PathBuf],
    dirs: &[PathBuf],
    shards: Option<(&Path, usize)>,
    jsonl: Option<&Path>,
    exclude: &HashSet<String>,
) -> io::Result<Report> {
    let opts = WriteOpts {
        exclude: exclude.clone(),
        repeated_lines: 0,
    };
    run_with(reference, dirs, shards, jsonl, &opts)
}

/// Deduplicación completa con todas las opciones de escritura.
pub fn run_with(
    reference: &[PathBuf],
    dirs: &[PathBuf],
    shards: Option<(&Path, usize)>,
    jsonl: Option<&Path>,
    opts: &WriteOpts,
) -> io::Result<Report> {
    let exclude = &opts.exclude;
    let refs = parts(reference)?;
    let reference_docs: u64 = refs.iter().map(|p| p.docs).sum();
    let parts = parts(dirs)?;
    let all: Vec<Part> = refs.iter().chain(parts.iter()).cloned().collect();
    let keep = decide(&all)?;
    let mut sw = match shards {
        Some((d, n)) => Some(ShardWriter::create(d, n)?),
        None => None,
    };
    // Con un nombre acabado en .gz, el JSONL sale comprimido.
    let mut jw: Option<JsonlOut> = match jsonl {
        Some(p) if p.to_string_lossy().ends_with(".gz") => {
            Some(JsonlOut::Gz(flate2::write::GzEncoder::new(
                BufWriter::new(File::create(p)?),
                flate2::Compression::best(),
            )))
        }
        Some(p) => Some(JsonlOut::Plain(BufWriter::new(File::create(p)?))),
        None => None,
    };
    let mut report = Report {
        files: parts.len(),
        reference_docs,
        docs: keep.len() as u64 - reference_docs,
        ..Default::default()
    };
    let mut id = reference_docs as usize;
    for p in &parts {
        let counts = if opts.repeated_lines > 0 {
            Some(line_counts(&p.jsonl)?)
        } else {
            None
        };
        let mut n = 0u64;
        for line in BufReader::new(File::open(&p.jsonl)?).lines() {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            n += 1;
            let k = *keep.get(id).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: más documentos que en su .sig", p.jsonl.display()),
                )
            })?;
            id += 1;
            if !k {
                report.removed += 1;
                continue;
            }
            let mut v: serde_json::Value = serde_json::from_str(&line)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if !exclude.is_empty() {
                let host = v["url"]
                    .as_str()
                    .and_then(|u| url::Url::parse(u).ok())
                    .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                    .unwrap_or_default();
                if exclude.contains(&host) {
                    report.excluded += 1;
                    continue;
                }
            }
            let mut changed = false;
            if let Some(c) = &counts {
                let text = v["text"].as_str().unwrap_or_default();
                let mut dropped = 0u64;
                let kept: Vec<&str> = text
                    .split('\n')
                    .filter(|l| {
                        let rep = !l.trim().is_empty()
                            && c.get(&line_key(l)).copied().unwrap_or(0) >= opts.repeated_lines;
                        dropped += u64::from(rep);
                        !rep
                    })
                    .collect();
                if dropped > 0 {
                    report.repeated_lines += dropped;
                    let new = kept.join("\n").trim().to_string();
                    if new.chars().count() < MIN_CHARS_AFTER_STRIP {
                        report.emptied += 1;
                        continue;
                    }
                    v["chars"] = serde_json::json!(new.chars().count());
                    v["text"] = serde_json::Value::String(new);
                    changed = true;
                }
            }
            report.kept += 1;
            if let Some(w) = sw.as_mut() {
                let text = v["text"].as_str().unwrap_or_default();
                w.write(text)?;
            }
            if let Some(w) = jw.as_mut() {
                if changed {
                    serde_json::to_writer(&mut *w, &v)?;
                } else {
                    w.write_all(line.as_bytes())?;
                }
                w.write_all(b"\n")?;
            }
        }
        if n != p.docs {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{}: {n} documentos y su .sig dice {}",
                    p.jsonl.display(),
                    p.docs
                ),
            ));
        }
    }
    if let Some(w) = sw {
        w.finish()?;
    }
    match jw {
        Some(JsonlOut::Plain(mut w)) => w.flush()?,
        Some(JsonlOut::Gz(w)) => w.finish()?.flush()?,
        None => {}
    }
    Ok(report)
}

enum JsonlOut {
    Plain(BufWriter<File>),
    Gz(flate2::write::GzEncoder<BufWriter<File>>),
}

impl Write for JsonlOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            JsonlOut::Plain(w) => w.write(b),
            JsonlOut::Gz(w) => w.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            JsonlOut::Plain(w) => w.flush(),
            JsonlOut::Gz(w) => w.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_keeps_lowest() {
        let mut uf = UnionFind((0..5).collect());
        uf.union(3, 1);
        uf.union(4, 3);
        uf.union(2, 0);
        assert_eq!(
            (0..5).map(|i| uf.find(i)).collect::<Vec<_>>(),
            [0, 1, 0, 1, 1]
        );
    }
}
