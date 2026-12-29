//! Shards de texto en el formato de los corpus de Auralis
//! (`scripts/fetch_c2_corpus.py`): `NNNN.txt`, un párrafo por línea, cada
//! documento seguido de una línea vacía, y `shards.tsv` con el tamaño y el
//! sha256 de cada shard (`# shard\tbytes\tsha256`).
//!
//! El shard de un documento lo deciden los 4 primeros bytes (little-endian)
//! del sha256 de su texto: el reparto no depende del orden de entrada.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

pub struct ShardWriter {
    dir: PathBuf,
    files: Vec<BufWriter<File>>,
    docs: Vec<u64>,
}

pub fn shard_of(sha256: &[u8; 32], n: usize) -> usize {
    u32::from_le_bytes([sha256[0], sha256[1], sha256[2], sha256[3]]) as usize % n
}

impl ShardWriter {
    /// Crea `n` shards vacíos en `dir`. Falla si ya hay un `shards.tsv`, para
    /// no mezclar dos construcciones.
    pub fn create(dir: &Path, n: usize) -> io::Result<Self> {
        if n == 0 || n > 10_000 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shards: entre 1 y 10000",
            ));
        }
        fs::create_dir_all(dir)?;
        if dir.join("shards.tsv").exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} ya tiene shards.tsv", dir.display()),
            ));
        }
        let files = (0..n)
            .map(|i| File::create(dir.join(format!("{i:04}.txt"))).map(BufWriter::new))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            dir: dir.to_path_buf(),
            files,
            docs: vec![0; n],
        })
    }

    pub fn write(&mut self, text: &str) -> io::Result<usize> {
        let h: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let i = shard_of(&h, self.files.len());
        let f = &mut self.files[i];
        f.write_all(text.as_bytes())?;
        f.write_all(b"\n\n")?;
        self.docs[i] += 1;
        Ok(i)
    }

    /// Cierra los shards y escribe `shards.tsv`. Devuelve su ruta.
    pub fn finish(self) -> io::Result<PathBuf> {
        for mut f in self.files {
            f.flush()?;
        }
        let mut tsv = String::from("# shard\tbytes\tsha256\tdocuments\n");
        for (i, docs) in self.docs.iter().enumerate() {
            let name = format!("{i:04}.txt");
            let path = self.dir.join(&name);
            let (bytes, sha) = sha256_file(&path)?;
            tsv.push_str(&format!("{name}\t{bytes}\t{sha}\t{docs}\n"));
        }
        let out = self.dir.join("shards.tsv");
        fs::write(&out, tsv)?;
        Ok(out)
    }
}

pub fn sha256_file(path: &Path) -> io::Result<(u64, String)> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h.update(&buf[..n]);
    }
    let hex = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((total, hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ac-shards-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn writes_auralis_format_and_table() {
        let d = tmp("fmt");
        let mut w = ShardWriter::create(&d, 4).unwrap();
        let a = w.write("uno\ndos").unwrap();
        let b = w.write("tres").unwrap();
        let tsv = fs::read_to_string(w.finish().unwrap()).unwrap();
        assert_eq!(tsv.lines().count(), 5);
        let shard_a = fs::read_to_string(d.join(format!("{a:04}.txt"))).unwrap();
        assert!(shard_a.contains("uno\ndos\n\n"));
        let shard_b = fs::read_to_string(d.join(format!("{b:04}.txt"))).unwrap();
        assert!(shard_b.contains("tres\n\n"));
        // No se reabre sobre una construcción terminada.
        assert!(ShardWriter::create(&d, 4).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn same_text_same_shard() {
        let h: [u8; 32] = Sha256::digest(b"hola").into();
        assert_eq!(shard_of(&h, 64), shard_of(&h, 64));
        assert!(shard_of(&h, 64) < 64);
    }
}
