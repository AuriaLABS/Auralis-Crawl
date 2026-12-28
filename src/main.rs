//! CLI de Auralis-Crawl.
//!
//! ```text
//! auralis-crawl warc --out docs.jsonl [--min-chars N] [--no-dedup] FICHERO.warc.gz...
//! auralis-crawl robots ROBOTS.TXT RUTA [--agent AuralisCrawl]
//! ```

use auralis_crawl::pipeline::{Config, Pipeline};
use auralis_crawl::robots::Robots;
use auralis_crawl::{warc, USER_AGENT_PRODUCT};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
uso:
  auralis-crawl warc --out FICHERO.jsonl [--min-chars N] [--no-dedup] WARC...
      Extrae texto de los registros response HTML, respeta las exclusiones de
      IA y TDM, filtra, deduplica y escribe un JSONL con la procedencia de cada
      documento. El informe por motivo de descarte sale por stderr.
  auralis-crawl robots ROBOTS.TXT RUTA [--agent PRODUCTO]
      Dice si PRODUCTO (por defecto AuralisCrawl) puede pedir RUTA.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("warc") => cmd_warc(&args[1..]),
        Some("robots") => cmd_robots(&args[1..]),
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_warc(args: &[String]) -> Result<(), String> {
    let mut cfg = Config::default();
    let mut out: Option<PathBuf> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = it.next().map(PathBuf::from),
            "--min-chars" => {
                cfg.min_chars = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--min-chars necesita un número")?
            }
            "--no-dedup" => cfg.dedup = None,
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => inputs.push(PathBuf::from(s)),
        }
    }
    let out = out.ok_or(format!("falta --out\n{USAGE}"))?;
    if inputs.is_empty() {
        return Err(format!("falta al menos un WARC\n{USAGE}"));
    }

    let mut w = BufWriter::new(File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?);
    let mut pipe = Pipeline::new(cfg);
    let mut records = 0u64;
    for path in &inputs {
        let name = path.display().to_string();
        let reader = warc::open(path).map_err(|e| format!("{name}: {e}"))?;
        for rec in reader {
            let rec = rec.map_err(|e| format!("{name}: registro {records}: {e}"))?;
            records += 1;
            if let Ok(doc) = pipe.process(&rec, &name) {
                serde_json::to_writer(&mut w, &doc).map_err(|e| e.to_string())?;
                w.write_all(b"\n").map_err(|e| e.to_string())?;
            }
        }
    }
    w.flush().map_err(|e| e.to_string())?;

    eprintln!("registros: {records}");
    eprintln!("guardados: {}", pipe.kept);
    for (reason, n) in &pipe.skipped {
        let r = serde_json::to_string(reason).unwrap_or_default();
        eprintln!("descartados {}: {n}", r.trim_matches('"'));
    }
    Ok(())
}

fn cmd_robots(args: &[String]) -> Result<(), String> {
    let mut agent = USER_AGENT_PRODUCT.to_string();
    let mut pos: Vec<&String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--agent" {
            agent = it.next().ok_or("--agent necesita un valor")?.clone();
        } else {
            pos.push(a);
        }
    }
    let [file, path] = pos[..] else {
        return Err(USAGE.to_string());
    };
    let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let r = Robots::parse(&src);
    let ok = r.allowed(&agent, path);
    println!(
        "{} {agent} {path}",
        if ok { "permitido" } else { "prohibido" }
    );
    if let Some(d) = r.crawl_delay(&agent) {
        println!("crawl-delay {d}");
    }
    Ok(())
}
