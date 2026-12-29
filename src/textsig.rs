//! Firmas MinHash de corpus que ya son texto (los shards de Auralis:
//! `NNNN.txt`, un párrafo por línea y una línea vacía tras cada documento),
//! para usarlos como referencia en [`crate::globaldedup`].
//!
//! Por cada fichero deja en el directorio de salida `NOMBRE.sig` y
//! `NOMBRE.done`, como [`crate::batch`], pero sin `.jsonl`: un directorio de
//! referencia solo sirve para quitar de los demás lo que ya está en él, y sus
//! documentos no se vuelven a escribir. `.done` guarda el tamaño y el sha256
//! del fichero; al relanzar se salta si no ha cambiado.

use crate::batch::write_sig;
use crate::dedup::{self, Params};
use crate::shards::sha256_file;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Report {
    pub files: usize,
    pub skipped: usize,
    pub docs: u64,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Done {
    input: String,
    bytes: u64,
    sha256: String,
    docs: u64,
}

/// Documentos de un shard de texto: bloques de líneas separados por una
/// línea vacía, con los párrafos unidos por `\n`.
pub fn documents(path: &Path) -> io::Result<Vec<String>> {
    let mut docs = Vec::new();
    let mut cur = String::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let line = line?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !cur.is_empty() {
                docs.push(std::mem::take(&mut cur));
            }
        } else {
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(line);
        }
    }
    if !cur.is_empty() {
        docs.push(cur);
    }
    Ok(docs)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn one(path: &Path, out: &Path, params: &Params) -> io::Result<Option<u64>> {
    let s = stem(path);
    let done = out.join(format!("{s}.done"));
    let (bytes, sha) = sha256_file(path)?;
    if let Ok(raw) = fs::read(&done) {
        if let Ok(d) = serde_json::from_slice::<Done>(&raw) {
            if d.bytes == bytes && d.sha256 == sha && out.join(format!("{s}.sig")).exists() {
                return Ok(None);
            }
        }
    }
    let _ = fs::remove_file(&done);
    let docs = documents(path)?;
    let keys: Vec<Vec<u64>> = docs.iter().map(|d| dedup::band_keys(d, params)).collect();
    let tmp = out.join(format!("{s}.sig.tmp"));
    write_sig(&tmp, params.bands, &keys)?;
    fs::rename(&tmp, out.join(format!("{s}.sig")))?;
    let d = Done {
        input: path.display().to_string(),
        bytes,
        sha256: sha,
        docs: docs.len() as u64,
    };
    let tmp = out.join(format!("{s}.done.tmp"));
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(&d).map_err(io::Error::other)?,
    )?;
    fs::rename(&tmp, &done)?;
    Ok(Some(d.docs))
}

/// Calcula las firmas de `files` en `out` con `jobs` hilos. Los nombres de
/// los ficheros (sin extensión) deben ser distintos.
pub fn run(files: &[PathBuf], out: &Path, jobs: usize, params: &Params) -> io::Result<Report> {
    let mut seen = HashSet::new();
    for f in files {
        if !seen.insert(stem(f)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("dos ficheros se llaman {}", stem(f)),
            ));
        }
    }
    fs::create_dir_all(out)?;
    let next = AtomicUsize::new(0);
    let report = Mutex::new(Report::default());
    let error: Mutex<Option<io::Error>> = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1).min(files.len().max(1)) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { break };
                if error.lock().unwrap().is_some() {
                    break;
                }
                match one(f, out, params) {
                    Ok(r) => {
                        let mut rep = report.lock().unwrap();
                        rep.files += 1;
                        match r {
                            Some(n) => rep.docs += n,
                            None => rep.skipped += 1,
                        }
                    }
                    Err(e) => {
                        *error.lock().unwrap() =
                            Some(io::Error::new(e.kind(), format!("{}: {e}", f.display())));
                    }
                }
            });
        }
    });
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }
    Ok(report.into_inner().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_documents_on_blank_lines() {
        let d = std::env::temp_dir().join(format!("ac-textsig-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let p = d.join("0000.txt");
        fs::write(&p, "uno\ndos\n\ntres\r\n\r\n\n\ncuatro").unwrap();
        assert_eq!(documents(&p).unwrap(), ["uno\ndos", "tres", "cuatro"]);
        fs::remove_dir_all(&d).unwrap();
    }
}
