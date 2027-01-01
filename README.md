# Auralis-Crawl

Herramientas en Rust para construir los corpus de
[Auralis](https://github.com/AuriaLABS/Auralis) a partir de la web, con la
procedencia de cada documento y respetando las exclusiones de sus autores.

- **Pipeline de WARC**: lee rastreos ya hechos (Common Crawl, Internet
  Archive), extrae el contenido principal de las páginas HTML (sin menús ni
  pies), descarta las que reservan sus derechos para IA o minería de datos,
  aplica reglas de calidad, detecta la lengua con un modelo
  propio, borra datos personales, deduplica y escribe shards para
  `auralis dataset build`.
- **Rastreador**: robots.txt, TDMRep, `noai`/`noimageai` y al menos 1 s
  entre peticiones a un sitio. También respeta las reservas de minería de
  textos y datos **escritas** en las páginas (art. 67.3 TRLPI, art. 4 de la
  Directiva 2019/790, avisos legales): pide pronto el aviso legal y deja el
  sitio entero al ver una. `reservas` las busca en lo ya rastreado y
  `dedup`, `pairs` e `images` dejan fuera esos sitios con `--exclude-hosts`.

Diseño, reglas y estado: [docs/DESIGN.md](docs/DESIGN.md).

## Uso

```sh
cargo build --release

# WARC → JSONL (un documento por línea, con URL, fecha, sha256 y texto)
target/release/auralis-crawl warc --out docs.jsonl CC-MAIN-*.warc.gz

# Detector de idioma propio: texto de Wikipedia (en streaming) y entrenamiento
target/release/auralis-crawl langid fetch-wiki --out wiki --langs es,en,pt,ca,gl,fr,it
target/release/auralis-crawl langid train --out c2.alid es=wiki/es.txt pt=wiki/pt.txt en=wiki/en.txt

# Solo español y portugués, en 64 shards para auralis dataset build
target/release/auralis-crawl warc --langid c2.alid --lang es,pt \
    --out-dir c2 --shards 64 CC-MAIN-*.warc.gz

# Muchos WARC: en paralelo, reanudable y repartido entre máquinas, leídos
# directamente de Common Crawl (sin guardarlos en disco)
target/release/auralis-crawl batch --list warc.paths.gz \
    --base-url https://data.commoncrawl.org/ --worker 0/4 --jobs 8 \
    --langid c2.alid --lang es,pt --work-dir trabajo-0
# ...y deduplicación global de los directorios de todas las máquinas
target/release/auralis-crawl dedup --out-dir c2 --shards 64 trabajo-0 trabajo-1 trabajo-2 trabajo-3

# Rastreo propio: la lista de C2 que va dentro del programa, descubriendo
# hasta 2000 sitios, solo páginas en las lenguas de C2 (se reanuda al relanzar)
target/release/auralis-crawl crawl --out-dir rastreo --explore 2000 \
    --langid idioma.alid --lang es,en,pt,ca,gl,fr,it

# Y sus imágenes: robots.txt y TDMRep del host de la imagen, noai/noimageai,
# 1 s por host; reducidas a 384 px en JPEG, en tar de WebDataset
# (CLAVE.jpg + CLAVE.json con texto, página y licencia). Reanudable.
target/release/auralis-crawl images --out-dir imagenes --jobs 48 pares.jsonl.gz

# Pares de Wikimedia Commons, del volcado de CirrusSearch (sin rastrear):
# pies y descripciones en es, gl, ca…, solo con licencia libre por imagen
target/release/auralis-crawl commons --out-dir commons --chunks 1
target/release/auralis-crawl batch --work-dir rastreo-batch --list lista-warc.txt \
    --langid idioma.alid --lang es,en,pt,ca,gl,fr,it

# Añadir el rastreo a un corpus ya construido (c2-multi) sin tocarlo:
# firmas de sus shards de texto, y dedup contra ellas (el corpus manda)
target/release/auralis-crawl textsig --out-dir c2m-ref --jobs 4 ../Auralis/data/c2m/*.txt
target/release/auralis-crawl dedup --against c2m-ref --out-dir c2m-crawl --shards 128 rastreo-batch

# Pares imagen-texto (alt y figcaption) de los WARC, para la etapa multimodal
target/release/auralis-crawl pairs --out pares.jsonl.gz --list lista-warc.txt \
    --langid idioma.alid --lang es,en,pt,ca,gl,fr,it

# Sitios con reserva de TDM escrita en lo ya rastreado, y el corpus sin
# ellos ni los avisos repetidos en varias páginas del mismo sitio
target/release/auralis-crawl reservas --out reservas.tsv rastreo
target/release/auralis-crawl dedup --exclude-hosts reservas.tsv --repeated-lines 3 \
    --out-dir shards --shards 16 rastreo-batch

# Contenido principal de una página, y por qué se descarta cada bloque
target/release/auralis-crawl html pagina.html --all

# ¿Puede AuralisCrawl pedir esta ruta según este robots.txt?
target/release/auralis-crawl robots robots.txt /ruta
```

El informe (documentos por lengua, descartes por motivo: `not_html`,
`ai_opt_out`, `tdm_reserved`, `too_short`, `low_quality`, `language`,
`near_duplicate`…, y datos personales borrados) sale por stderr.

## Desarrollo

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

## Licencia

Todo el código es AGPL-3.0-only, con licencia comercial aparte para quien no
quiera cumplir la AGPL (contacto: [@kalekoi](https://github.com/kalekoi)). Las
contribuciones externas solo se aceptan con cesión de derechos a AuriaLABS.
Copyright (C) 2026 Víctor Hermida Prada (kalekói, AuriaLABS).
