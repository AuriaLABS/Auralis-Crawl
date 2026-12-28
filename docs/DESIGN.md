# Diseño de Auralis-Crawl

Auralis-Crawl construye corpus para [Auralis](https://github.com/AuriaLABS/Auralis)
a partir de la web, en Rust y sin componentes preentrenados de terceros. Tiene
dos piezas, en este orden:

1. **Pipeline de WARC.** Procesa rastreos ya hechos (Common Crawl, Internet
   Archive) y conjuntos publicados en WARC. No pide nada a ningún sitio.
2. **Rastreador dirigido.** Pide páginas por su cuenta, solo de una lista de
   dominios o APIs aprobados, para fuentes que los rastreos públicos cubren mal.

El repositorio solo guarda código, documentación y manifiestos. El texto
procesado va a almacenamiento, nunca a git.

## Relación con la política de datos de Auralis

El ROADMAP de Auralis fija para C2 que **no se rastrea la web por cuenta
propia**: C2 usa conjuntos publicados para entrenar (FineWeb-2, Wikipedia…).
Por eso:

- La **pieza 1** puede servir ya a C2, para reprocesar esos mismos rastreos con
  filtros propios o para cubrir lenguas que faltan.
- La **pieza 2** está pensada para C3 en adelante. Usarla para C2 exige cambiar
  antes esa línea del ROADMAP.

## Pieza 1: pipeline de WARC

```
WARC(.gz) ─► registro response ─► HTTP 200 + HTML ─► exclusiones IA/TDM
          ─► extracción de texto ─► calidad ─► idioma ─► datos personales
          ─► dedup ─► JSONL y/o shards de Auralis
```

| Paso | Estado | Módulo |
|---|---|---|
| Lectura WARC 1.0/1.1, gzip multimiembro, en streaming | hecho | `warc` |
| Respuesta HTTP: estado, cabeceras, `charset` | hecho | `http` |
| Exclusiones: `X-Robots-Tag: noai`, `tdm-reservation`, `<meta name="robots">` | hecho | `pipeline`, `robots` |
| Texto de HTML: quita `script`/`style`/`head`, un bloque por línea, entidades, UTF-8 o Windows-1252 | hecho, básico | `extract` |
| Filtros: longitud mínima, proporción de letras, líneas repetidas | hecho | `pipeline` |
| Deduplicación aproximada MinHash + LSH (16 × 8, umbral 0,8) | hecho, en memoria | `dedup` |
| Salida JSONL con procedencia y sha256 por documento | hecho | `pipeline` |
| Identificación de idioma propia, n-gramas de caracteres 1–4 | hecho; falta entrenarla con Wikipedia | `langid` |
| Datos personales: correos, teléfonos, DNI/NIE e IBAN válidos | hecho | `pii` |
| Salida en shards para `auralis dataset build` | hecho | `shards` |
| Contenido principal (quitar menús, pies, publicidad) | pendiente | — |
| Filtro de calidad aprendido | pendiente | — |
| Deduplicación distribuida entre corpus y máquinas | pendiente | — |

### Identificación de idioma

Sin modelos de terceros: Bayes ingenuo multinomial sobre n-gramas de
caracteres de 1 a 4, resumidos por hash en 2¹⁸ casillas (un modelo de
6 lenguas ocupa 6 MB). Se entrena con texto plano de cada lengua:

```sh
auralis-crawl langid train --out c2.alid es=es.txt en=en.txt pt=pt.txt ...
auralis-crawl langid eval c2.alid es=es-test.txt ...   # párrafos separados por línea vacía
auralis-crawl warc --langid c2.alid --lang es,pt,ca,en,fr,it --out-dir c2 --shards 64 ...
```

Cada documento lleva la lengua elegida y su `lang_margin`: la ventaja media
por n-grama, en nats, sobre la segunda. Por debajo de `--min-lang-margin`
(0,02 por defecto) se descarta como dudoso.

**Primera medida** (diciembre de 2026), con Europarl de `nltk_data`: 8
sesiones por lengua para entrenar (unos 2,3 M de caracteres cada una) y 2 para
medir. Para el catalán solo había la Declaración Universal de Derechos Humanos
(5 000 caracteres para entrenar y 27 párrafos para medir).

| Prueba | Exactitud |
|---|---|
| Frases de 40–150 caracteres, es/en/pt/fr/it | 10 038/10 041 (99,97 %) |
| Bloques de 5 frases, es/en/pt/fr/it | 2 387/2 387 (100 %) |
| Catalán, párrafos de la misma Declaración | 27/27 |

Con suavizado 0,5 el catalán no ganaba nunca: con tan poco texto sus
probabilidades quedaban aplanadas. Con 0,05 se reconoce, pero una frase
política catalana corta («El parlament de Catalunya ha aprovat la llei») sale
como español: hace falta Wikipedia en catalán. Europarl es además un solo
registro (debates parlamentarios); la medida que vale es con Wikipedia para
entrenar y una muestra de FineWeb-2 o HPLT, con sus etiquetas, para medir.

Un texto mezclado da una lengua con buen margen (la mayoritaria): el margen
mide duda entre lenguas, no mezcla. Detectar mezclas por párrafo es trabajo
pendiente.

### Datos personales

`pii` sustituye por marcas (`<EMAIL>`, `<TELEFONO>`, `<DNI>`, `<IBAN>`):
correos; teléfonos españoles (9 cifras que empiezan por 6–9, con o sin
`+34`, separadas por espacio o guion) e internacionales con `+`; DNI y NIE
solo si la letra de control es válida, e IBAN solo si pasa el mod 97. Los
puntos no cuentan como separador de teléfono porque en español marcan los
miles. Nombres de personas y direcciones postales quedan sin tratar.

### Shards

`--out-dir DIR --shards N` escribe `NNNN.txt` en el formato de
`scripts/fetch_c2_corpus.py` (un párrafo por línea, documentos separados por
una línea vacía) y `shards.tsv` con bytes, sha256 y documentos de cada uno. El
shard lo deciden los 4 primeros bytes del sha256 del texto, así que no
depende del orden de entrada. Probado con `auralis dataset build`.

### Calidad

Primero heurísticas (las actuales más las de C4/Gopher: palabras por frase,
símbolos, listas de viñetas, líneas que acaban en puntuación). Después, un
clasificador pequeño entrenado por nosotros que distinga páginas parecidas a
Wikipedia o a los libros de dominio público de C1 de páginas web al azar.

### Deduplicación a escala

El índice actual vive en memoria y sirve para un fichero o unos pocos. Para
corpus de cientos de GB:

1. Cada máquina calcula las firmas MinHash de sus WARC y las escribe con el
   id del documento.
2. Las claves de banda se reparten por hash entre las máquinas de la red de
   confianza (la de [ADR 0003](https://github.com/AuriaLABS/Auralis/blob/main/docs/adr/0003-trusted-network.md)).
3. Cada máquina forma los grupos de duplicados de sus claves; la unión de
   grupos (union-find) decide qué documento se queda: el de la fuente con más
   prioridad y, dentro de ella, el primero por orden fijo.

Así la misma deduplicación sirve para mezclar FineWeb-2, HPLT, FinePDFs y lo
que procesemos nosotros sin repetir texto.

## Pieza 2: rastreador dirigido

Solo se rastrea lo que está en `sources/allowlist.toml` (por crear), con un
responsable y un motivo por dominio. Reglas, que el código hace cumplir y no
se pueden desactivar por opción:

- **robots.txt (RFC 9309)** con el token `AuralisCrawl`; si no se puede leer
  por un error 5xx, no se rastrea ese sitio. `Crawl-delay` se respeta.
- **Reservas TDM**: `tdm-reservation` en cabecera o `<meta>`, el fichero
  `/.well-known/tdmrep.json` (W3C TDMRep) y `X-Robots-Tag`/`meta robots` con
  `noai`. Con reserva, la página no se guarda.
- **Sin saltarse medidas técnicas**: nada detrás de registro, muro de pago o
  CAPTCHA. Lista de dominios de piratería excluidos.
- **Identificable**: `User-Agent: AuralisCrawl/<versión> (+https://github.com/AuriaLABS/Auralis-Crawl)`
  con una dirección de contacto para pedir exclusiones, que se atienden.
- **Educado**: una conexión por dominio, como mínimo 1 s entre peticiones
  (o el `Crawl-delay`, si es mayor), y retroceso ante 429 y 503.
- **APIs antes que HTML**: si la fuente tiene API de datos abiertos (BOE, por
  ejemplo), se usa la API y se aceptan sus condiciones de reutilización.
- **Procedencia**: cada respuesta se guarda en WARC propio con fecha, URL y
  cabeceras; el pipeline de la pieza 1 lo procesa igual que Common Crawl.

Estas reglas siguen las del Código de Buenas Prácticas del AI Act para
modelos de propósito general (respetar robots.txt y las reservas legibles por
máquina, no eludir medidas técnicas, excluir dominios piratas). Antes de
publicar un modelo entrenado con datos rastreados hay que revisarlas con
quien se ocupe de los aspectos legales.

## Formato de salida

Un JSON por línea:

| Campo | Contenido |
|---|---|
| `url` | `WARC-Target-URI` |
| `fetched_at` | `WARC-Date` |
| `warc_file`, `warc_record_id`, `warc_index` | dónde está el original |
| `lang_declared` | atributo `lang` de `<html>`, si lo hay |
| `title` | `<title>` |
| `tdm_policy` | `tdm-policy` declarada, para revisarla |
| `sha256` | del texto extraído |
| `chars` | caracteres del texto |
| `text` | un bloque por línea |

Con `url` y `warc_record_id` cualquier documento se puede volver a buscar en
el WARC original, y con `sha256` se comprueba que el texto no ha cambiado.

## Fuera de alcance por ahora

Rastreo general de la web, audio, imagen y vídeo. Las fuentes multimodales
(Common Voice, Multilingual LibriSpeech…) se descargan como conjuntos
publicados, con sus propias condiciones.
