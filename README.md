# Auralis-Crawl

Herramientas en Rust para construir los corpus de
[Auralis](https://github.com/AuriaLABS/Auralis) a partir de la web, con la
procedencia de cada documento y respetando las exclusiones de sus autores.

- **Pipeline de WARC**: lee rastreos ya hechos (Common Crawl, Internet
  Archive), extrae el texto de las páginas HTML, descarta las que reservan sus
  derechos para IA o minería de datos, filtra y deduplica.
- **Rastreador dirigido** (en diseño): solo dominios aprobados, robots.txt y
  reservas TDM obligatorios.

Diseño, reglas y estado: [docs/DESIGN.md](docs/DESIGN.md).

## Uso

```sh
cargo build --release

# WARC → JSONL (un documento por línea, con URL, fecha, sha256 y texto)
target/release/auralis-crawl warc --out docs.jsonl CC-MAIN-*.warc.gz

# ¿Puede AuralisCrawl pedir esta ruta según este robots.txt?
target/release/auralis-crawl robots robots.txt /ruta
```

El informe de descartes por motivo (`not_html`, `ai_opt_out`,
`tdm_reserved`, `too_short`, `low_quality`, `near_duplicate`…) sale por stderr.

## Desarrollo

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Licencia MIT.
