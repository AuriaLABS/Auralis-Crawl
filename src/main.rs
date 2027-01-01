//! CLI de Auralis-Crawl. `auralis-crawl --help` da el uso.

use auralis_crawl::batch;
use auralis_crawl::content;
use auralis_crawl::dedup;
use auralis_crawl::extract;
use auralis_crawl::globaldedup;
use auralis_crawl::langid::{self, Model, Trainer};
use auralis_crawl::pipeline::{Config, Pipeline};
use auralis_crawl::robots::Robots;
use auralis_crawl::shards::ShardWriter;
use auralis_crawl::textsig;
use auralis_crawl::{remote, warc, wiki, USER_AGENT_PRODUCT};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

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

  auralis-crawl batch --work-dir DIR [--jobs N] [--list RUTAS[.gz]] [--base-url URL]
                      [--worker I/N] [opciones del pipeline de warc] [WARC|URL...]
      Procesa muchos WARC en paralelo. Por cada uno deja en DIR un .jsonl, un
      .sig (claves MinHash) y un .done; al relanzar salta los terminados.
      Las entradas pueden ser URL: se leen en streaming y se reanudan si la
      conexión se corta. --list lee las rutas de un fichero, una por línea (o
      un warc.paths.gz de Common Crawl, con --base-url
      https://data.commoncrawl.org/); --worker I/N toma la parte I (desde 0)
      de N, para repartir la lista entre máquinas. --jobs es también el número
      de descargas simultáneas.
  auralis-crawl crawl --out-dir DIR [--sites SITIOS.toml] [--explore N] [--jobs N]
                      [--langid MODELO.alid --lang es,pt,...] [--contact X] [--delay S]
                      [--max-pages N] [--discovered-pages N] [--discover-langs es,gl,...]
      Rastrea la web y guarda WARC en DIR. Sin --sites usa la lista de C2 que
      va dentro del programa. Con --explore N (por defecto 2000; 0 para solo
      la lista) va añadiendo los sitios a los que enlazan las páginas
      guardadas, hasta N sitios. Respeta robots.txt, TDMRep y noai, no pasa
      de registros ni muros de pago, y espera como mínimo 1 s (--delay, que
      no baja de 1) entre peticiones a un mismo sitio. Con --langid y --lang
      solo guarda, y solo sigue, las páginas de esas lenguas. Al relanzar
      sigue donde lo dejó.
  auralis-crawl estado DIR
      Resumen de un directorio de rastreo (páginas, tamaño, sitios, lenguas y
      por qué hay sitios sin páginas). crawl lo escribe además en
      DIR/estado.txt cada minuto.
  auralis-crawl pairs --out PARES.jsonl[.gz] [--langid MODELO.alid --lang es,...]
                      [--list RUTAS] [--exclude-hosts reservas.tsv] WARC...
      Pares imagen-texto (alt o figcaption) de las páginas HTML, para la etapa
      multimodal. No descarga imágenes: deja la URL de la imagen, el texto, la
      página y su licencia (rel=license). Respeta noai, noimageai y TDM, quita
      iconos, textos vacíos y repetidos, y borra datos personales.
  auralis-crawl images --out-dir DIR [--jobs N] [--max-per-host N] [--max-side PX]
                       [--contact X] [--delay S] [--exclude-hosts reservas.tsv] PARES.jsonl[.gz]
      Descarga las imágenes de los pares, con las mismas reglas que el
      rastreo (robots.txt y TDMRep del host de la imagen, noai, noimageai y
      tdm-reservation, al menos 1 s entre peticiones a un host). Las reduce a
      384 px de lado mayor en JPEG, quita las pequeñas y las repetidas, y las
      guarda en tar de WebDataset (CLAVE.jpg + CLAVE.json con texto, página y
      licencia). Al relanzar sigue donde lo dejó.
  auralis-crawl commons --out-dir DIR [--date FECHA] [--chunks N] [--langs es,gl,...]
                        [--langid MODELO.alid]
                        [FICHERO.json.bz2...]
      Pares imagen-texto de Wikimedia Commons, del volcado de CirrusSearch
      (commonswiki_file), sin rastrear el sitio: pies y descripciones escritos
      por personas en esas lenguas, con la licencia libre de cada imagen
      (CC0, dominio público, CC BY, CC BY-SA). Con --langid quita los textos
      que están claramente en otra lengua que la declarada. Un DIR/commons-NNNNN.jsonl.gz
      por trozo e informe.json por lengua y licencia. Sin ficheros, lee los
      trozos en streaming desde dumps.wikimedia.org (sin --date, del volcado
      más reciente). Reanudable por trozo.
  auralis-crawl dedup [--out-dir DIR --shards N] [--out FICHERO.jsonl] [--against REF]...
                      [--exclude-hosts reservas.tsv]... [--repeated-lines N] WORKDIR...
      Deduplicación global de uno o varios directorios de batch, por este
      orden de prioridad. Escribe los documentos que se quedan. Con --against
      (de textsig) quita además lo que se parezca a un corpus ya construido,
      que tiene prioridad y no se escribe. Con --exclude-hosts no escribe los
      documentos de esos sitios (reservas de TDM, de reservas o de crawl).
      Con --repeated-lines N quita las líneas que salen en N o más páginas
      del mismo sitio (avisos de cookies, pies, menús); 3 va bien.
  auralis-crawl reservas [--jobs N] [--out reservas.tsv] DIR_O_WARC...
      Busca en las páginas ya rastreadas (texto entero, pie incluido) las
      reservas de minería de textos y datos escritas (art. 67.3 TRLPI, art. 4
      de la Directiva 2019/790, avisos legales) y escribe los sitios en
      reservas.tsv, con la regla, la URL y el trozo. crawl ya deja de rastrear
      un sitio al verla y lo anota en DIR/reservas.tsv.
  auralis-crawl textsig --out-dir REF [--jobs N] SHARD.txt...
      Firmas MinHash de shards de texto de Auralis (un documento por bloque,
      separados por una línea vacía), para dedup --against. Al relanzar salta
      los ficheros que no han cambiado.

  auralis-crawl langid train --out MODELO.alid [--buckets N] LENGUA=FICHERO...
      Entrena el detector de idioma con texto plano de cada lengua.
  auralis-crawl langid fetch-wiki --out DIR [--date AAAAMMDD] [--langs es,en,...]
                                [--train-chars N] [--test-chars N] [--min-chars N]
      Lee en streaming el principio del índice de CirrusSearch de Wikipedia de
      cada lengua y deja en DIR LENGUA.txt (entrenar), LENGUA-doc.txt y
      LENGUA-short.txt (probar). Por defecto: es,en,pt,ca,gl,fr,it, 20 M y 2 M
      caracteres, volcado 20261220, artículos de 1000 caracteres o más.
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
        Some("batch") => cmd_batch(&args[1..]),
        Some("dedup") => cmd_dedup(&args[1..]),
        Some("textsig") => cmd_textsig(&args[1..]),
        Some("crawl") => cmd_crawl(&args[1..]),
        Some("pairs") => cmd_pairs(&args[1..]),
        Some("images") => cmd_images(&args[1..]),
        Some("commons") => cmd_commons(&args[1..]),
        Some("reservas") => cmd_reservas(&args[1..]),
        Some("estado") => cmd_estado(&args[1..]),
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

/// Opciones del pipeline comunes a `warc` y `batch`. Devuelve `true` si `a`
/// era una de ellas.
fn pipeline_opt<'a>(
    a: &str,
    it: &mut impl Iterator<Item = &'a String>,
    cfg: &mut Config,
    model_path: &mut Option<String>,
) -> Result<bool, String> {
    match a {
        "--langid" => *model_path = Some(need(it, a)?.clone()),
        "--lang" => {
            cfg.langs = need(it, a)?
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        }
        "--min-lang-margin" => cfg.min_lang_margin = num(need(it, a)?, a)?,
        "--min-lang-fit" => cfg.min_lang_fit = num(need(it, a)?, a)?,
        "--min-chars" => cfg.min_chars = num(need(it, a)?, a)?,
        "--no-main-content" => cfg.main_content = None,
        "--no-pii" => cfg.redact_pii = false,
        _ => return Ok(false),
    }
    Ok(true)
}

/// Carga el modelo de idioma y comprueba que conoce las lenguas pedidas.
fn model_for(cfg: &Config, model_path: Option<&str>) -> Result<Option<Arc<Model>>, String> {
    if !cfg.langs.is_empty() && model_path.is_none() {
        return Err("--lang necesita --langid MODELO".into());
    }
    let model = model_path.map(load_model).transpose()?.map(Arc::new);
    if let Some(m) = &model {
        if let Some(l) = cfg.langs.iter().find(|l| !m.langs().contains(l)) {
            return Err(format!(
                "el modelo no conoce la lengua {l}; tiene {:?}",
                m.langs()
            ));
        }
    }
    Ok(model)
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
            "--no-dedup" => cfg.dedup = None,
            s if pipeline_opt(s, &mut it, &mut cfg, &mut model_path)? => {}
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
    if inputs.is_empty() {
        return Err(format!("falta al menos un WARC\n{USAGE}"));
    }
    let model = model_for(&cfg, model_path.as_deref())?;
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
    eprintln!("líneas de aviso quitadas: {}", pipe.notices_removed);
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
        Some("fetch-wiki") => {
            let mut out: Option<PathBuf> = None;
            let mut date = "20261220".to_string();
            let mut langs = vec!["es", "en", "pt", "ca", "gl", "fr", "it"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>();
            let mut train_chars: u64 = 20_000_000;
            let mut test_chars: u64 = 2_000_000;
            let mut min_chars: u64 = 1000;
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--out" => out = Some(need(&mut it, a)?.into()),
                    "--date" => date = need(&mut it, a)?.clone(),
                    "--langs" => {
                        langs = need(&mut it, a)?
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .collect()
                    }
                    "--train-chars" => train_chars = num(need(&mut it, a)?, a)?,
                    "--test-chars" => test_chars = num(need(&mut it, a)?, a)?,
                    "--min-chars" => min_chars = num(need(&mut it, a)?, a)?,
                    s => return Err(format!("opción desconocida: {s}\n{USAGE}")),
                }
            }
            let out = out.ok_or("falta --out")?;
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            let fetcher = Arc::new(remote::Fetcher::default());
            for l in &langs {
                eprintln!("{l}: {}", wiki::shard_url(l, &date));
                let st = wiki::fetch(
                    l,
                    &date,
                    &out,
                    train_chars,
                    test_chars,
                    min_chars,
                    fetcher.clone(),
                )
                .map_err(|e| format!("{l}: {e}"))?;
                eprintln!(
                    "{l}: {} artículos y {} caracteres para entrenar; {} para probar ({} frases cortas)",
                    st.train_docs, st.train_chars, st.test_docs, st.short_units
                );
                if st.train_docs == 0 {
                    return Err(format!(
                        "{l}: no salió ningún artículo; ¿ha cambiado el formato?"
                    ));
                }
            }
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

fn cmd_batch(args: &[String]) -> Result<(), String> {
    let mut cfg = Config::default();
    let mut model_path: Option<String> = None;
    let mut work: Option<PathBuf> = None;
    let mut jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut list: Option<String> = None;
    let mut worker: Option<(usize, usize)> = None;
    let mut base_url: Option<String> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--work-dir" => work = Some(need(&mut it, a)?.into()),
            "--jobs" => jobs = num(need(&mut it, a)?, a)?,
            "--list" => list = Some(need(&mut it, a)?.clone()),
            "--base-url" => base_url = Some(need(&mut it, a)?.clone()),
            "--worker" => {
                let v = need(&mut it, a)?;
                let (i, n) = v
                    .split_once('/')
                    .ok_or("--worker es I/N, por ejemplo 0/4")?;
                let (i, n): (usize, usize) = (num(i, a)?, num(n, a)?);
                if n == 0 || i >= n {
                    return Err(format!("--worker {v}: hace falta 0 <= I < N"));
                }
                worker = Some((i, n));
            }
            s if pipeline_opt(s, &mut it, &mut cfg, &mut model_path)? => {}
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => inputs.push(PathBuf::from(s)),
        }
    }
    let work = work.ok_or("falta --work-dir")?;
    if let Some(l) = &list {
        let raw = std::fs::read(l).map_err(|e| format!("{l}: {e}"))?;
        // Common Crawl publica la lista como warc.paths.gz.
        let text = if l.ends_with(".gz") {
            let mut s = String::new();
            flate2::read::MultiGzDecoder::new(&raw[..])
                .read_to_string(&mut s)
                .map_err(|e| format!("{l}: {e}"))?;
            s
        } else {
            String::from_utf8(raw).map_err(|e| format!("{l}: {e}"))?
        };
        inputs.extend(
            text.lines()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('#'))
                .map(|s| PathBuf::from(remote::resolve(s, base_url.as_deref()))),
        );
    }
    if let Some((i, n)) = worker {
        inputs = batch::worker_slice(&inputs, i, n);
    }
    if inputs.is_empty() {
        return Err(format!("no hay WARC que procesar\n{USAGE}"));
    }
    let model = model_for(&cfg, model_path.as_deref())?;
    let start = std::time::Instant::now();
    let fetcher = Arc::new(remote::Fetcher::default());
    let r = batch::run_with(&inputs, &work, jobs, &cfg, model, fetcher, |m| {
        eprintln!("{m}")
    })
    .map_err(|e| e.to_string())?;
    let kept: u64 = r.processed.iter().map(|f| f.kept).sum();
    let records: u64 = r.processed.iter().map(|f| f.records).sum();
    eprintln!(
        "WARC: {} ya hechos, {} procesados ahora, {} con error",
        r.done_before,
        r.processed.len(),
        r.failed.len()
    );
    eprintln!(
        "registros: {records}, guardados: {kept}, en {:.1} s con {jobs} hilos",
        start.elapsed().as_secs_f64()
    );
    if !r.failed.is_empty() {
        for (f, e) in &r.failed {
            eprintln!("  error {f}: {e}");
        }
        return Err(format!(
            "{} WARC con error; relanza para reintentarlos",
            r.failed.len()
        ));
    }
    Ok(())
}

fn cmd_crawl(args: &[String]) -> Result<(), String> {
    use auralis_crawl::crawl;
    let mut out: Option<PathBuf> = None;
    let mut sites_path: Option<PathBuf> = None;
    let mut contact = crawl::DEFAULT_CONTACT.to_string();
    let mut delay = 1.0f64;
    let mut opts = crawl::ExploreOpts::default();
    let mut max_pages: Option<usize> = None;
    let mut pcfg = Config::default();
    let mut model_path: Option<String> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out-dir" => out = Some(need(&mut it, a)?.into()),
            "--sites" => sites_path = Some(need(&mut it, a)?.into()),
            "--contact" => contact = need(&mut it, a)?.clone(),
            "--delay" => delay = num(need(&mut it, a)?, a)?,
            "--explore" => opts.max_sites = num(need(&mut it, a)?, a)?,
            "--jobs" => opts.jobs = num(need(&mut it, a)?, a)?,
            "--max-pages" => max_pages = Some(num(need(&mut it, a)?, a)?),
            "--discovered-pages" => opts.discovered_pages = num(need(&mut it, a)?, a)?,
            "--discover-langs" => {
                opts.discover_langs = need(&mut it, a)?
                    .split(',')
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            }
            s if pipeline_opt(s, &mut it, &mut pcfg, &mut model_path)? => {}
            s => return Err(format!("opción desconocida: {s}\n{USAGE}")),
        }
    }
    let out = out.ok_or("falta --out-dir")?;
    if delay.is_nan() || delay < 1.0 {
        return Err("--delay no puede bajar de 1 s".into());
    }
    if contact.trim().is_empty() {
        return Err("--contact no puede ir vacío".into());
    }
    let mut sites = match &sites_path {
        Some(p) => crawl::load_sites(p)?,
        None => crawl::parse_sites(crawl::DEFAULT_SITES)?,
    };
    if let Some(n) = max_pages {
        for s in &mut sites {
            s.max_pages = n;
        }
    }
    let model = model_for(&pcfg, model_path.as_deref())?;
    let lang_filter = match model {
        Some(m) if !pcfg.langs.is_empty() => Some(crawl::LangFilter {
            model: m,
            langs: pcfg.langs.clone(),
            min_margin: pcfg.min_lang_margin,
            min_fit: pcfg.min_lang_fit,
            min_chars: pcfg.min_chars,
        }),
        _ => None,
    };
    let cfg = crawl::Config {
        contact,
        min_delay: std::time::Duration::from_secs_f64(delay),
        max_page_bytes: 5 << 20,
        max_pdf_bytes: 20 << 20,
        timeout: std::time::Duration::from_secs(30),
        lang_filter,
    };
    eprintln!("user-agent: {}", cfg.user_agent());
    let opts = crawl::ExploreOpts {
        max_sites: opts.max_sites.max(sites.len()),
        ..opts
    };
    let start = std::time::Instant::now();
    let summary = crawl::explore(&sites, &cfg, &out, &opts, &|m| eprintln!("{m}"))
        .map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!(
        "rastreo terminado: {} sitios de {} conocidos, {} páginas guardadas en esta tanda, {:.0} min",
        summary.sites_done,
        summary.sites_known,
        summary.pages_stored,
        start.elapsed().as_secs_f64() / 60.0
    );
    Ok(())
}

fn cmd_images(args: &[String]) -> Result<(), String> {
    use auralis_crawl::{crawl, images};
    let mut out: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;
    let mut contact = crawl::DEFAULT_CONTACT.to_string();
    let mut delay = 1.0f64;
    let mut icfg = images::ImageConfig::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--exclude-hosts" => icfg.exclude_pages.extend(read_exclude(need(&mut it, a)?)?),
            "--out-dir" => out = Some(need(&mut it, a)?.into()),
            "--contact" => contact = need(&mut it, a)?.clone(),
            "--delay" => delay = num(need(&mut it, a)?, a)?,
            "--jobs" => icfg.jobs = num(need(&mut it, a)?, a)?,
            "--max-per-host" => icfg.max_per_host = num(need(&mut it, a)?, a)?,
            "--max-side" => icfg.max_side = num(need(&mut it, a)?, a)?,
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => input = Some(s.into()),
        }
    }
    let out = out.ok_or("falta --out-dir")?;
    let input = input.ok_or("falta el fichero de pares")?;
    if delay.is_nan() || delay < 1.0 {
        return Err("--delay no puede bajar de 1 s".into());
    }
    if contact.trim().is_empty() {
        return Err("--contact no puede ir vacío".into());
    }
    if icfg.max_side < icfg.min_side {
        return Err(format!("--max-side no puede bajar de {}", icfg.min_side));
    }
    let cfg = crawl::Config {
        contact,
        min_delay: std::time::Duration::from_secs_f64(delay),
        max_page_bytes: 5 << 20,
        max_pdf_bytes: 0,
        timeout: std::time::Duration::from_secs(30),
        lang_filter: None,
    };
    eprintln!("user-agent: {}", cfg.user_agent());
    let start = std::time::Instant::now();
    let r = images::download(&input, &out, &cfg, &icfg, &|m| eprintln!("{m}"))
        .map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!(
        "imágenes terminado: {} guardadas ({:.0} MB) de {} intentos en {} hosts, {:.0} min",
        r.saved,
        r.bytes as f64 / 1e6,
        r.tried,
        r.hosts,
        start.elapsed().as_secs_f64() / 60.0
    );
    eprintln!(
        "  robots: {}, tdm/noai: {}, sin acceso: {}, errores http: {}, no imagen: {}, ilegibles: {}, pequeñas: {}, repetidas: {}, con licencia: {}",
        r.skipped_robots, r.skipped_tdm_noai, r.unreachable, r.http_errors, r.not_image, r.undecodable, r.too_small, r.duplicate, r.with_license
    );
    Ok(())
}

fn cmd_commons(args: &[String]) -> Result<(), String> {
    use auralis_crawl::{commons, remote};
    use std::sync::Arc;
    let mut out: Option<PathBuf> = None;
    let mut date: Option<String> = None;
    let mut chunks: usize = usize::MAX;
    let mut langs: Vec<String> = ["es", "gl", "ca", "pt", "en", "fr", "it", "eu", "ast"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut files: Vec<String> = Vec::new();
    let mut model: Option<Model> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--langid" => model = Some(load_model(need(&mut it, a)?)?),
            "--out-dir" => out = Some(need(&mut it, a)?.into()),
            "--date" => date = Some(need(&mut it, a)?.clone()),
            "--chunks" => chunks = num(need(&mut it, a)?, a)?,
            "--langs" => {
                langs = need(&mut it, a)?
                    .split(',')
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            }
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => files.push(s.to_string()),
        }
    }
    let out = out.ok_or("falta --out-dir")?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let fetcher = Arc::new(remote::Fetcher::default());
    let sources: Vec<String> = if files.is_empty() {
        let date = match date {
            Some(d) => d,
            None => {
                let d = commons::latest_date()?;
                eprintln!("volcado de {d}");
                d
            }
        };
        // Los trozos van por número: no se mezclan volcados de fechas distintas.
        let stamp = out.join("fecha.txt");
        match std::fs::read_to_string(&stamp) {
            Ok(prev) if prev.trim() != date => {
                return Err(format!(
                    "{} tiene trozos del volcado {}, no de {date}: usa otra carpeta o --date {}",
                    out.display(),
                    prev.trim(),
                    prev.trim()
                ))
            }
            Ok(_) => {}
            Err(_) => std::fs::write(&stamp, &date).map_err(|e| e.to_string())?,
        }
        (0..chunks.min(100_000))
            .map(|n| commons::chunk_url(&date, n))
            .collect()
    } else {
        files
    };
    let report_path = out.join("informe.json");
    let mut total = commons::Report::default();
    let mut done = 0usize;
    for (n, src) in sources.iter().enumerate() {
        let dest = out.join(format!("commons-{n:05}.jsonl.gz"));
        let rep = out.join(format!("commons-{n:05}.informe.json"));
        if dest.exists() && rep.exists() {
            if let Ok(r) = std::fs::read(&rep) {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&r) {
                    add_commons(&mut total, &v);
                }
            }
            done += 1;
            continue;
        }
        eprintln!("{src}");
        let lines = match commons::open_chunk(src, &fetcher) {
            Ok(l) => l,
            Err(e) => return Err(format!("{src}: {e}")),
        };
        let tmp = out.join(format!("commons-{n:05}.jsonl.gz.tmp"));
        let f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut gz =
            flate2::write::GzEncoder::new(std::io::BufWriter::new(f), flate2::Compression::best());
        let mut r = commons::Report::default();
        let res = commons::extract(lines, &langs, 128, model.as_ref(), &mut gz, &mut r);
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            // Sin el trozo (404 tras el último): se acaba.
            if done > 0 && files_is_remote(src) && r.docs == 0 {
                eprintln!("no hay más trozos ({e})");
                break;
            }
            return Err(format!("{src}: {e}"));
        }
        gz.finish()
            .and_then(|mut w| w.flush())
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        std::fs::write(&rep, serde_json::to_vec_pretty(&r).unwrap_or_default())
            .map_err(|e| e.to_string())?;
        eprintln!(
            "  {} imágenes, {} con pares, {} pares; {:?}",
            r.images, r.images_with_pairs, r.pairs, r.by_lang
        );
        add_commons(&mut total, &serde_json::to_value(&r).unwrap_or_default());
        done += 1;
        std::fs::write(
            &report_path,
            serde_json::to_vec_pretty(&total).unwrap_or_default(),
        )
        .map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &report_path,
        serde_json::to_vec_pretty(&total).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    eprintln!(
        "commons terminado: {done} trozos, {} imágenes, {} con pares, {} pares",
        total.images, total.images_with_pairs, total.pairs
    );
    eprintln!("  por lengua: {:?}", total.by_lang);
    eprintln!("  por licencia: {:?}", total.by_license);
    Ok(())
}

fn files_is_remote(s: &str) -> bool {
    auralis_crawl::remote::is_url(s)
}

/// Suma un informe de trozo (en JSON) al total.
fn add_commons(t: &mut auralis_crawl::commons::Report, v: &serde_json::Value) {
    let n = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    t.docs += n("docs");
    t.files += n("files");
    t.images += n("images");
    t.too_small += n("too_small");
    t.no_text += n("no_text");
    t.no_free_license += n("no_free_license");
    t.wrong_lang += n("wrong_lang");
    t.images_with_pairs += n("images_with_pairs");
    t.pairs += n("pairs");
    t.pii_redactions += n("pii_redactions");
    for (k, m) in [
        ("by_lang", &mut t.by_lang),
        ("by_license", &mut t.by_license),
        ("by_source", &mut t.by_source),
    ] {
        if let Some(o) = v.get(k).and_then(|x| x.as_object()) {
            for (kk, vv) in o {
                *m.entry(kk.clone()).or_default() += vv.as_u64().unwrap_or(0);
            }
        }
    }
}

fn cmd_reservas(args: &[String]) -> Result<(), String> {
    use auralis_crawl::{crawl, tdmtext};
    let mut jobs = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut out = PathBuf::from("reservas.tsv");
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--jobs" => jobs = num(need(&mut it, a)?, a)?,
            "--out" => out = need(&mut it, a)?.into(),
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => inputs.push(s.into()),
        }
    }
    if inputs.is_empty() {
        return Err(format!("falta un directorio o WARC\n{USAGE}"));
    }
    let mut files = Vec::new();
    for p in &inputs {
        if p.is_dir() {
            files.extend(crawl::warc_files(p).map_err(|e| format!("{}: {e}", p.display()))?);
        } else {
            files.push(p.clone());
        }
    }
    eprintln!("{} WARC, {jobs} hilos", files.len());
    let start = std::time::Instant::now();
    let n = files.len();
    let t = tdmtext::scan_warcs(&files, jobs, &|i| eprintln!("  {i} de {n}"));
    let mut text = String::new();
    for (h, r) in &t.reserved {
        text.push_str(&tdmtext::tsv_line(h, r));
        text.push('\n');
        eprintln!("{h}: {} ({})", r.rule, r.url);
    }
    std::fs::write(&out, text).map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!(
        "{} sitios con reserva escrita, en {:.0} min; lista en {}",
        t.reserved.len(),
        start.elapsed().as_secs_f64() / 60.0,
        out.display()
    );
    Ok(())
}

/// Hosts de un `reservas.tsv`.
fn read_exclude(p: &str) -> Result<std::collections::HashSet<String>, String> {
    auralis_crawl::tdmtext::read_hosts(std::path::Path::new(p)).map_err(|e| format!("{p}: {e}"))
}

fn url_host(u: &str) -> String {
    url::Url::parse(u)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

fn cmd_estado(args: &[String]) -> Result<(), String> {
    let dir = args.first().ok_or("uso: auralis-crawl estado DIR")?;
    let s = auralis_crawl::status::summarize(std::path::Path::new(dir))
        .map_err(|e| format!("{dir}: {e}"))?;
    print!("{}", auralis_crawl::status::render(&s, None));
    Ok(())
}

fn cmd_pairs(args: &[String]) -> Result<(), String> {
    use auralis_crawl::pairs;
    let mut out: Option<String> = None;
    let mut pcfg = Config::default();
    let mut model_path: Option<String> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut exclude: std::collections::HashSet<String> = Default::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(need(&mut it, a)?.clone()),
            "--exclude-hosts" => exclude.extend(read_exclude(need(&mut it, a)?)?),
            "--list" => {
                let l = need(&mut it, a)?;
                let text = std::fs::read_to_string(l).map_err(|e| format!("{l}: {e}"))?;
                inputs.extend(
                    text.lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.starts_with('#'))
                        .map(PathBuf::from),
                );
            }
            s if pipeline_opt(s, &mut it, &mut pcfg, &mut model_path)? => {}
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => inputs.push(PathBuf::from(s)),
        }
    }
    let out = out.ok_or("falta --out")?;
    if inputs.is_empty() {
        return Err(format!("no hay WARC\n{USAGE}"));
    }
    let model = model_for(&pcfg, model_path.as_deref())?;
    let mut ex = pairs::Extractor::new(pairs::Config {
        model,
        langs: pcfg.langs.clone(),
        ..pairs::Config::default()
    });
    let file = File::create(&out).map_err(|e| format!("{out}: {e}"))?;
    let mut w: Box<dyn Write> = if out.ends_with(".gz") {
        Box::new(flate2::write::GzEncoder::new(
            BufWriter::new(file),
            flate2::Compression::best(),
        ))
    } else {
        Box::new(BufWriter::new(file))
    };
    for f in &inputs {
        let reader = warc::open(f).map_err(|e| format!("{}: {e}", f.display()))?;
        for rec in reader {
            let rec = match rec {
                Ok(r) => r,
                // Un WARC cortado al final (rastreo interrumpido): lo leído vale.
                Err(e) => {
                    eprintln!("{}: {e}", f.display());
                    break;
                }
            };
            for p in ex.record(&rec) {
                if !exclude.is_empty() && exclude.contains(&url_host(&p.page_url)) {
                    continue;
                }
                let line = serde_json::to_string(&p).map_err(|e| e.to_string())?;
                writeln!(w, "{line}").map_err(|e| e.to_string())?;
            }
        }
    }
    w.flush().map_err(|e| e.to_string())?;
    drop(w);
    eprintln!(
        "{}",
        serde_json::to_string_pretty(&ex.report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_dedup(args: &[String]) -> Result<(), String> {
    let mut out_dir: Option<PathBuf> = None;
    let mut shards: Option<usize> = None;
    let mut out: Option<PathBuf> = None;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut against: Vec<PathBuf> = Vec::new();
    let mut exclude: std::collections::HashSet<String> = Default::default();
    let mut repeated: u32 = 0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--exclude-hosts" => {
                let p = need(&mut it, a)?;
                exclude.extend(
                    auralis_crawl::tdmtext::read_hosts(std::path::Path::new(p))
                        .map_err(|e| format!("{p}: {e}"))?,
                )
            }
            "--repeated-lines" => repeated = num(need(&mut it, a)?, a)?,
            "--out-dir" => out_dir = Some(need(&mut it, a)?.into()),
            "--shards" => shards = Some(num(need(&mut it, a)?, a)?),
            "--out" => out = Some(need(&mut it, a)?.into()),
            "--against" => against.push(need(&mut it, a)?.into()),
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => dirs.push(PathBuf::from(s)),
        }
    }
    if out_dir.is_some() != shards.is_some() {
        return Err("--out-dir y --shards van juntos".into());
    }
    if out_dir.is_none() && out.is_none() {
        return Err(format!("falta --out-dir/--shards o --out\n{USAGE}"));
    }
    if dirs.is_empty() {
        return Err(format!("falta al menos un directorio de batch\n{USAGE}"));
    }
    let shard_arg = match (&out_dir, shards) {
        (Some(d), Some(n)) => Some((d.as_path(), n)),
        _ => None,
    };
    let wopts = globaldedup::WriteOpts {
        exclude: exclude.clone(),
        repeated_lines: repeated,
    };
    let r = globaldedup::run_with(&against, &dirs, shard_arg, out.as_deref(), &wopts)
        .map_err(|e| e.to_string())?;
    if repeated > 0 {
        eprintln!(
            "líneas repetidas en {repeated}+ páginas del mismo sitio quitadas: {}; documentos que se quedaron sin texto: {}",
            r.repeated_lines, r.emptied
        );
    }
    if !exclude.is_empty() {
        eprintln!(
            "sitios con reserva de TDM: {}; documentos suyos quitados: {}",
            exclude.len(),
            r.excluded
        );
    }
    if !against.is_empty() {
        eprintln!("referencia: {} documentos", r.reference_docs);
    }
    eprintln!(
        "ficheros: {}, documentos: {}, se quedan: {}, duplicados quitados: {} ({:.1} %)",
        r.files,
        r.docs,
        r.kept,
        r.removed,
        100.0 * r.removed as f64 / r.docs.max(1) as f64
    );
    Ok(())
}

fn cmd_textsig(args: &[String]) -> Result<(), String> {
    let mut out: Option<PathBuf> = None;
    let mut jobs = 4usize;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out-dir" => out = Some(need(&mut it, a)?.into()),
            "--jobs" => jobs = num(need(&mut it, a)?, a)?,
            s if s.starts_with("--") => return Err(format!("opción desconocida: {s}\n{USAGE}")),
            s => files.push(PathBuf::from(s)),
        }
    }
    let out = out.ok_or(format!("falta --out-dir\n{USAGE}"))?;
    if files.is_empty() {
        return Err(format!("falta al menos un shard\n{USAGE}"));
    }
    let r =
        textsig::run(&files, &out, jobs, &dedup::Params::default()).map_err(|e| e.to_string())?;
    eprintln!(
        "ficheros: {} ({} sin cambios), documentos nuevos: {}",
        r.files, r.skipped, r.docs
    );
    Ok(())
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
