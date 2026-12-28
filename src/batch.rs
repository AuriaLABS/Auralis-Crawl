//! Procesado de muchos WARC: en paralelo, reanudable y repartible entre
//! máquinas.
//!
//! Por cada WARC de entrada se escriben en el directorio de trabajo:
//!
//! - `NOMBRE.jsonl`: los documentos guardados, como en `warc --out`.
//! - `NOMBRE.sig`: las claves de banda MinHash de esos documentos, en el
//!   mismo orden, para la deduplicación global ([`crate::globaldedup`]).
//! - `NOMBRE.done`: el informe del fichero en JSON. Se escribe el último;
//!   mientras no existe, el WARC está pendiente.
//!
//! Los tres se escriben primero con extensión `.tmp` y se renombran al
//! terminar, así que un corte nunca deja un resultado a medias. Al volver a
//! lanzar, los WARC con `.done` se saltan.
//!
//! Una entrada puede ser una ruta local o una URL (`https://…`), que se lee
//! en streaming con [`crate::remote`]: el WARC no llega a guardarse en disco.
//!
//! La salida de cada WARC solo depende de ese WARC: el resultado es el mismo
//! con 1 hilo o con 64, y en una máquina o repartido entre varias.

use crate::dedup;
use crate::langid::Model;
use crate::pipeline::{Config, Pipeline, Skip};
use crate::remote::{self, Fetcher};
use crate::warc;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const SIG_MAGIC: &[u8; 4] = b"ACSG";
const SIG_VERSION: u32 = 1;

/// Informe de un WARC (`NOMBRE.done`).
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize, PartialEq)]
pub struct FileReport {
    pub input: String,
    pub records: u64,
    pub kept: u64,
    pub skipped: BTreeMap<String, u64>,
    pub quality_fails: BTreeMap<String, u64>,
    pub by_lang: BTreeMap<String, u64>,
    pub pii: u64,
    /// Líneas de aviso (cookies, JavaScript, derechos) quitadas.
    #[serde(default)]
    pub notices_removed: u64,
    pub seconds: f64,
}

/// Nombre de los ficheros de salida de un WARC:
/// `CC-MAIN-2025...-00042.warc.gz` → `CC-MAIN-2025...-00042`.
pub fn stem(input: &Path) -> String {
    let name = input
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = name.strip_suffix(".gz").unwrap_or(&name);
    let name = name.strip_suffix(".warc").unwrap_or(name);
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Selecciona la parte `i` de `n` de una lista: los elementos `i`, `i+n`,
/// `i+2n`… Con la misma lista en todas las máquinas, cada una toma su parte
/// sin coordinarse.
pub fn worker_slice<T: Clone>(items: &[T], i: usize, n: usize) -> Vec<T> {
    items.iter().skip(i).step_by(n.max(1)).cloned().collect()
}

/// Escribe las claves de banda en orden por banda: banda 0 de todos los
/// documentos, después banda 1… Así la deduplicación lee una banda cada vez.
pub fn write_sig(path: &Path, bands: usize, keys: &[Vec<u64>]) -> io::Result<()> {
    let mut w = BufWriter::new(File::create(path)?);
    w.write_all(SIG_MAGIC)?;
    w.write_all(&SIG_VERSION.to_le_bytes())?;
    w.write_all(&(bands as u32).to_le_bytes())?;
    w.write_all(&(keys.len() as u64).to_le_bytes())?;
    for b in 0..bands {
        for k in keys {
            w.write_all(&k[b].to_le_bytes())?;
        }
    }
    w.flush()
}

/// Cabecera de un `.sig`: (bandas, documentos).
pub fn read_sig_header(path: &Path) -> io::Result<(usize, u64)> {
    let mut f = File::open(path)?;
    let mut h = [0u8; 20];
    io::Read::read_exact(&mut f, &mut h)?;
    if &h[..4] != SIG_MAGIC || u32::from_le_bytes(h[4..8].try_into().unwrap()) != SIG_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: no es un .sig", path.display()),
        ));
    }
    let bands = u32::from_le_bytes(h[8..12].try_into().unwrap()) as usize;
    let n = u64::from_le_bytes(h[12..20].try_into().unwrap());
    Ok((bands, n))
}

/// Las claves de la banda `band` de todos los documentos de un `.sig`.
pub fn read_sig_band(path: &Path, band: usize) -> io::Result<Vec<u64>> {
    use std::io::{Read, Seek, SeekFrom};
    let (bands, n) = read_sig_header(path)?;
    if band >= bands {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "banda fuera de rango",
        ));
    }
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(20 + band as u64 * n * 8))?;
    let mut raw = vec![0u8; n as usize * 8];
    f.read_exact(&mut raw)?;
    Ok(raw
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect())
}

fn with_ext(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    dir.join(format!("{stem}.{ext}"))
}

/// Procesa un WARC y deja sus tres ficheros en `work`. Devuelve su informe.
pub fn process_file(
    input: &Path,
    work: &Path,
    cfg: &Config,
    model: Option<Arc<Model>>,
    fetcher: &Arc<Fetcher>,
) -> Result<FileReport, String> {
    let start = std::time::Instant::now();
    let stem = stem(input);
    let name = input.display().to_string();
    let mut cfg = cfg.clone();
    // La deduplicación entre documentos se hace después, global.
    let dedup_params = cfg.dedup.take().unwrap_or_default();
    let mut pipe = Pipeline::with_model(cfg, model);

    let tmp_jsonl = with_ext(work, &stem, "jsonl.tmp");
    let mut out = BufWriter::new(
        File::create(&tmp_jsonl).map_err(|e| format!("{}: {e}", tmp_jsonl.display()))?,
    );
    let mut keys: Vec<Vec<u64>> = Vec::new();
    let mut records = 0u64;
    let reader = if remote::is_url(&name) {
        warc::open_url(&name, fetcher.clone())
    } else {
        warc::open(input).map_err(|e| format!("{name}: {e}"))?
    };
    for rec in reader {
        let rec = rec.map_err(|e| format!("{name}: registro {records}: {e}"))?;
        records += 1;
        if let Ok(doc) = pipe.process(&rec, &name) {
            keys.push(dedup::band_keys(&doc.text, &dedup_params));
            serde_json::to_writer(&mut out, &doc).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);

    let tmp_sig = with_ext(work, &stem, "sig.tmp");
    write_sig(&tmp_sig, dedup_params.bands, &keys).map_err(|e| e.to_string())?;

    let report = FileReport {
        input: name,
        records,
        kept: pipe.kept,
        skipped: pipe
            .skipped
            .iter()
            .map(|(k, v)| (skip_name(*k), *v))
            .collect(),
        quality_fails: pipe
            .quality_fails
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect(),
        by_lang: pipe.by_lang.clone(),
        pii: pipe.pii.total() as u64,
        notices_removed: pipe.notices_removed,
        seconds: start.elapsed().as_secs_f64(),
    };
    let tmp_done = with_ext(work, &stem, "done.tmp");
    fs::write(&tmp_done, serde_json::to_vec_pretty(&report).unwrap()).map_err(|e| e.to_string())?;

    // El .done va el último: si existe, los otros dos también.
    for ext in ["jsonl", "sig", "done"] {
        fs::rename(
            with_ext(work, &stem, &format!("{ext}.tmp")),
            with_ext(work, &stem, ext),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(report)
}

fn skip_name(s: Skip) -> String {
    serde_json::to_string(&s)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string()
}

/// Resultado de un lote.
#[derive(Debug, Default)]
pub struct BatchReport {
    pub done_before: usize,
    pub processed: Vec<FileReport>,
    pub failed: Vec<(String, String)>,
}

/// Procesa `inputs` con `jobs` hilos, saltando los que ya tienen `.done`.
/// Un WARC que falla no para el lote: se informa y queda pendiente.
pub fn run(
    inputs: &[PathBuf],
    work: &Path,
    jobs: usize,
    cfg: &Config,
    model: Option<Arc<Model>>,
    progress: impl Fn(&str) + Sync,
) -> io::Result<BatchReport> {
    run_with(
        inputs,
        work,
        jobs,
        cfg,
        model,
        Arc::new(Fetcher::default()),
        progress,
    )
}

/// Como [`run`], con un [`Fetcher`] propio para las entradas que son URL.
pub fn run_with(
    inputs: &[PathBuf],
    work: &Path,
    jobs: usize,
    cfg: &Config,
    model: Option<Arc<Model>>,
    fetcher: Arc<Fetcher>,
    progress: impl Fn(&str) + Sync,
) -> io::Result<BatchReport> {
    fs::create_dir_all(work)?;
    // Dos WARC con el mismo nombre se pisarían.
    let mut seen = BTreeMap::new();
    for p in inputs {
        if let Some(prev) = seen.insert(stem(p), p) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} y {} darían el mismo nombre de salida",
                    prev.display(),
                    p.display()
                ),
            ));
        }
    }
    let pending: Vec<&PathBuf> = inputs
        .iter()
        .filter(|p| !with_ext(work, &stem(p), "done").exists())
        .collect();
    let done_before = inputs.len() - pending.len();

    let next = AtomicUsize::new(0);
    let results = Mutex::new(BatchReport {
        done_before,
        ..Default::default()
    });
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1).min(pending.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(input) = pending.get(i) else { break };
                let r = process_file(input, work, cfg, model.clone(), &fetcher);
                let mut res = results.lock().unwrap();
                match r {
                    Ok(rep) => {
                        progress(&format!(
                            "[{}/{}] {} — {} de {} registros",
                            done_before + res.processed.len() + res.failed.len() + 1,
                            inputs.len(),
                            input.display(),
                            rep.kept,
                            rep.records
                        ));
                        res.processed.push(rep);
                    }
                    Err(e) => {
                        progress(&format!("ERROR {}: {e}", input.display()));
                        res.failed.push((input.display().to_string(), e));
                    }
                }
            });
        }
    });
    let mut r = results.into_inner().unwrap();
    r.processed.sort_by(|a, b| a.input.cmp(&b.input));
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(
            stem(Path::new("/x/CC-MAIN-1-00042.warc.gz")),
            "CC-MAIN-1-00042"
        );
        assert_eq!(stem(Path::new("a b.warc")), "a_b");
    }

    #[test]
    fn worker_slices_cover_everything_once() {
        let items: Vec<u32> = (0..10).collect();
        let mut all: Vec<u32> = (0..3).flat_map(|i| worker_slice(&items, i, 3)).collect();
        all.sort();
        assert_eq!(all, items);
        assert_eq!(worker_slice(&items, 1, 3), [1, 4, 7]);
    }

    #[test]
    fn sig_roundtrip_by_band() {
        let d = std::env::temp_dir().join(format!("ac-sig-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let p = d.join("x.sig");
        let keys = vec![vec![1, 2, 3], vec![4, 5, 6]];
        write_sig(&p, 3, &keys).unwrap();
        assert_eq!(read_sig_header(&p).unwrap(), (3, 2));
        assert_eq!(read_sig_band(&p, 0).unwrap(), [1, 4]);
        assert_eq!(read_sig_band(&p, 2).unwrap(), [3, 6]);
        fs::remove_dir_all(&d).unwrap();
    }
}
