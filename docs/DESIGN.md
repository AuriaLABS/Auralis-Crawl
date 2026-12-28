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
          ─► extracción de texto ─► idioma ─► calidad ─► dedup ─► JSONL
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
| Identificación de idioma | **pendiente** | — |
| Contenido principal (quitar menús, pies, publicidad) | pendiente | — |
| Filtro de calidad aprendido | pendiente | — |
| Datos personales (correos, teléfonos, DNI/NIE) | pendiente | — |
| Deduplicación distribuida entre corpus y máquinas | pendiente | — |
| Salida en shards para `auralis dataset build` | pendiente | — |

### Identificación de idioma

Sin modelos de terceros: un clasificador propio de n-gramas de caracteres
(1–4) con Bayes ingenuo o regresión logística, entrenado con Wikipedia de cada
lengua (CC BY-SA, ya en el corpus de C2). Lenguas de C2 primero: español,
inglés, portugués, catalán, francés e italiano. Se mide contra el `lang`
declarado y contra las etiquetas de FineWeb-2 en una muestra.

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
