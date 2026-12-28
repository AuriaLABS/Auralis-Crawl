//! CLI de Auralis-Crawl. `auralis-crawl --help` da el uso.

use auralis_crawl::content;
use auralis_crawl::extract;
use auralis_crawl::langid::{self, Model, Trainer};
use auralis_crawl::pipeline::{Config, Pipeline};
use auralis_crawl::robots::Robots;
use auralis_crawl::shards::ShardWriter;
use auralis_crawl::{warc, USER_AGENT_PRODUCT};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
uso:
  auralis-crawl warc [--out FICHERO.jsonl] [--out-dir DIR --shards N]
                     [--langid MODELO.alid --lang es,pt,...] [--min-lang-margin X] [--min-lang-fit X]
                     [--min-chars N] [--no-main-content] [--no-dedup] [--no-pii] WARC...
      Extrae texto de los registros response HTML, respeta las exclusiones de
      IA y TDM, filtra, detecta la lengua, borra datos personales y deduplica.
      --out escribe un JSONL con la procedencia de cada documento; --out-dir,
      N shards de texto en el formato de Auralis con su shards.tsv. El informe
      sale por stderr.

  auralis-crawl langid train --out MODELO.alid [--buckets N] LENGUA=FICHERO...
      Entrena el detector de idioma con texto plano de cada lengua.
  auralis-crawl langid eval MODELO.alid LENGUA=FICHERO...
      Exactitud por párrafo (bloques separados por línea vacía) y confusiones.
  auralis-crawl langid guess MODELO.alid [TEXTO]
      Lengua de TEXTO, o de la entrada estándar.

  auralis-crawl html FICHERO.html [--all]
      Texto del contenido principal de una página (con --all, todos los
      bloques, con [x] y el motivo en los que el contenido principal descarta).

  auralis-crawl robots ROBOTS.TXT RUTA [--agent PRODUCTO]
      Dice si PRODUCTO (por defecto AuralisCrawl) puede pedir RUTA.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("warc") => cmd_warc(&args[1..]),
        Some("langid") => cmd_langid(&args[1..]),
        Some("robots") => cmd_robots(&args[1..]),
        Some("html") => cmd_html(&args[1..]),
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

fn need<'a>(it: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<&'a String, String> {
    it.next().ok_or(format!("{flag} necesita un valor"))
}

fn num<T: std::str::FromStr>(v: &str, flag: &str) -> Result<T, String> {
    v.parse()
        .map_err(|_| format!("{flag}: valor no válido: {v}"))
}

fn load_model(path: &str) -> Result<Model, String> {
    let f = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    Model::load(&mut BufReader::new(f)).map_err(|e| format!("{path}: {e}"))
}

fn cmd_warc(args: &[String]) -> Result<(), String> {
    let mut cfg = Config::default();
    let mut out: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut shards: Option<usize> = None;
    let mut model_path: Option<String> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(need(&mut it, a)?.into()),
            "--out-dir" => out_dir = Some(need(&mut it, a)?.into()),
            "--shards" => shards = Some(num(need(&mut it, a)?, a)?),
            "--langid" => model_path = Some(need(&mut it, a)?.clone()),
            "--lang" => {
                cfg.langs = need(&mut it, a)?
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "--min-lang-margin" => cfg.min_lang_margin = num(need(&mut it, a)?, a)?,
            "--min-lang-fit" => cfg.min_lang_fit = num(need(&mut it, a)?, a)?,
            "--min-chars" => cfg.min_chars = num(need(&mut it, a)?, a)?,
            "--no-dedup" => cfg.dedup = None,
            "--no-main-content" => cfg.main_content = None,
            "--no-pii" => cfg.redact_pii = false,
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => inputs.push(PathBuf::from(s)),
        }
    }
    if out.is_none() && out_dir.is_none() {
        return Err(format!("falta --out o --out-dir\n{USAGE}"));
    }
    if out_dir.is_some() != shards.is_some() {
        return Err("--out-dir y --shards van juntos".into());
    }
    if !cfg.langs.is_empty() && model_path.is_none() {
        return Err("--lang necesita --langid MODELO".into());
    }
    if inputs.is_empty() {
        return Err(format!("falta al menos un WARC\n{USAGE}"));
    }

    let model = model_path.as_deref().map(load_model).transpose()?;
    if let Some(m) = &model {
        if let Some(l) = cfg.langs.iter().find(|l| !m.langs().contains(l)) {
            return Err(format!(
                "el modelo no conoce la lengua {l}; tiene {:?}",
                m.langs()
            ));
        }
    }
    let mut jsonl = match &out {
        Some(p) => Some(BufWriter::new(
            File::create(p).map_err(|e| format!("{}: {e}", p.display()))?,
        )),
        None => None,
    };
    let mut shard_w = match (&out_dir, shards) {
        (Some(d), Some(n)) => {
            Some(ShardWriter::create(d, n).map_err(|e| format!("{}: {e}", d.display()))?)
        }
        _ => None,
    };

    let mut pipe = Pipeline::with_model(cfg, model);
    let mut records = 0u64;
    for path in &inputs {
        let name = path.display().to_string();
        let reader = warc::open(path).map_err(|e| format!("{name}: {e}"))?;
        for rec in reader {
            let rec = rec.map_err(|e| format!("{name}: registro {records}: {e}"))?;
            records += 1;
            let Ok(doc) = pipe.process(&rec, &name) else {
                continue;
            };
            if let Some(w) = shard_w.as_mut() {
                w.write(&doc.text).map_err(|e| e.to_string())?;
            }
            if let Some(w) = jsonl.as_mut() {
                serde_json::to_writer(&mut *w, &doc).map_err(|e| e.to_string())?;
                w.write_all(b"\n").map_err(|e| e.to_string())?;
            }
        }
    }
    if let Some(mut w) = jsonl {
        w.flush().map_err(|e| e.to_string())?;
    }
    if let Some(w) = shard_w {
        let tsv = w.finish().map_err(|e| e.to_string())?;
        eprintln!("shards: {}", tsv.display());
    }

    eprintln!("registros: {records}");
    eprintln!("guardados: {}", pipe.kept);
    for (lang, n) in &pipe.by_lang {
        eprintln!("  lengua {lang}: {n}");
    }
    for (reason, n) in &pipe.skipped {
        let r = serde_json::to_string(reason).unwrap_or_default();
        eprintln!("descartados {}: {n}", r.trim_matches('"'));
    }
    for (rule, n) in &pipe.quality_fails {
        eprintln!("  calidad {rule}: {n}");
    }
    let p = &pipe.pii;
    eprintln!(
        "datos personales borrados: {} (correos {}, teléfonos {}, DNI/NIE {}, IBAN {})",
        p.total(),
        p.email,
        p.phone,
        p.id,
        p.iban
    );
    Ok(())
}

/// `LENGUA=FICHERO` → (lengua, texto).
fn lang_files(specs: &[&String]) -> Result<Vec<(String, String)>, String> {
    specs
        .iter()
        .map(|s| {
            let (lang, file) = s
                .split_once('=')
                .ok_or(format!("se esperaba LENGUA=FICHERO, llegó {s}"))?;
            let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            Ok((lang.to_string(), text))
        })
        .collect()
}

fn cmd_langid(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str);
    let rest = args.get(1..).unwrap_or(&[]);
    match sub {
        Some("train") => {
            let mut out: Option<String> = None;
            let mut buckets = langid::DEFAULT_BUCKETS;
            let mut specs = Vec::new();
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--out" => out = Some(need(&mut it, a)?.clone()),
                    "--buckets" => buckets = num(need(&mut it, a)?, a)?,
                    _ => specs.push(a),
                }
            }
            let out = out.ok_or("falta --out")?;
            if specs.is_empty() {
                return Err("falta al menos un LENGUA=FICHERO".into());
            }
            let mut t = Trainer::new(buckets);
            for (lang, text) in lang_files(&specs)? {
                eprintln!("{lang}: {} caracteres", text.chars().count());
                t.add(&lang, &text);
            }
            let m = t.finish();
            let mut w = BufWriter::new(File::create(&out).map_err(|e| format!("{out}: {e}"))?);
            m.save(&mut w)
                .and_then(|_| w.flush())
                .map_err(|e| e.to_string())?;
            eprintln!("modelo: {out} ({} lenguas)", m.langs().len());
            Ok(())
        }
        Some("eval") => {
            let (model, specs) = rest.split_first().ok_or(USAGE)?;
            let m = load_model(model)?;
            let specs: Vec<&String> = specs.iter().collect();
            let mut total = 0u64;
            let mut right = 0u64;
            for (lang, text) in lang_files(&specs)? {
                let mut confusion: BTreeMap<String, u64> = BTreeMap::new();
                let mut n = 0u64;
                for para in text.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
                    let got = m.guess(para).map(|g| g.lang).unwrap_or_else(|| "?".into());
                    *confusion.entry(got).or_default() += 1;
                    n += 1;
                }
                let ok = confusion.get(&lang).copied().unwrap_or(0);
                total += n;
                right += ok;
                let pct = 100.0 * ok as f64 / n.max(1) as f64;
                println!("{lang}: {ok}/{n} ({pct:.1} %)  {confusion:?}");
            }
            println!(
                "total: {right}/{total} ({:.1} %)",
                100.0 * right as f64 / total.max(1) as f64
            );
            Ok(())
        }
        Some("guess") => {
            let (model, text) = rest.split_first().ok_or(USAGE)?;
            let m = load_model(model)?;
            let text = if text.is_empty() {
                let mut s = String::new();
                std::io::stdin()
                    .read_to_string(&mut s)
                    .map_err(|e| e.to_string())?;
                s
            } else {
                text.join(" ")
            };
            match m.guess(&text) {
                Some(g) => println!(
                    "{} margen {:.3} ajuste {:.3} (segunda: {})",
                    g.lang,
                    g.margin,
                    g.fit,
                    g.second.as_deref().unwrap_or("-")
                ),
                None => println!("? (sin letras)"),
            }
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

fn cmd_html(args: &[String]) -> Result<(), String> {
    let all = args.iter().any(|a| a == "--all");
    let file = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .ok_or(USAGE.to_string())?;
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let (_, blocks) = extract::html_blocks(&extract::decode(&bytes, None));
    let params = content::Params::default();
    if all {
        let why = content::explain(&blocks, &params);
        for (b, w) in blocks.iter().zip(why) {
            let mark = if matches!(w, "bueno" | "contexto") {
                "   "
            } else {
                "[x]"
            };
            println!("{mark} {w:9} {}", b.text);
        }
    } else {
        println!("{}", content::select(&blocks, &params).text);
    }
    Ok(())
}

fn cmd_robots(args: &[String]) -> Result<(), String> {
    let mut agent = USER_AGENT_PRODUCT.to_string();
    let mut pos: Vec<&String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--agent" {
            agent = need(&mut it, a)?.clone();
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
