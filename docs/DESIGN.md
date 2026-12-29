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

El ROADMAP de Auralis acepta para C2 Common Crawl procesado con Auralis-Crawl
y, desde diciembre de 2026, el rastreo propio con la pieza 2 y sus reglas, que
no se pueden desactivar.

## Pieza 1: pipeline de WARC

```
WARC(.gz) ─► registro response ─► HTTP 200 + HTML ─► exclusiones IA/TDM
          ─► bloques ─► contenido principal ─► idioma ─► calidad
          ─► datos personales ─► dedup ─► JSONL y/o shards de Auralis
```

| Paso | Estado | Módulo |
|---|---|---|
| Lectura WARC 1.0/1.1, gzip multimiembro, en streaming | hecho | `warc` |
| Respuesta HTTP: estado, cabeceras, `charset` | hecho | `http` |
| Exclusiones: `X-Robots-Tag: noai`, `tdm-reservation`, `<meta name="robots">` | hecho | `pipeline`, `robots` |
| Texto de HTML: quita `script`/`style`/`head`, un bloque por línea, entidades, UTF-8 o Windows-1252 | hecho, básico | `extract` |
| Contenido principal: quita menús, pies, barras laterales y listas de enlaces | hecho | `content` |
| Calidad por reglas (Gopher/C4) con palabras vacías por lengua | hecho | `quality` |
| Deduplicación aproximada MinHash + LSH (16 × 8, umbral 0,8) | hecho, en memoria | `dedup` |
| Salida JSONL con procedencia y sha256 por documento | hecho | `pipeline` |
| Identificación de idioma propia, n-gramas de caracteres 1–4, 23 lenguas | hecho; entrenada con Wikipedia | `langid`, `wiki` |
| Datos personales: correos, teléfonos, DNI/NIE e IBAN válidos | hecho | `pii` |
| Salida en shards para `auralis dataset build` | hecho | `shards` |
| Filtro de calidad aprendido | pendiente | — |
| Muchos WARC en paralelo, reanudable y repartible entre máquinas | hecho | `batch` |
| WARC por HTTP en streaming, reanudable tras cortes (Common Crawl) | hecho; sin probar contra data.commoncrawl.org | `remote` |
| Deduplicación global por bandas entre ficheros, directorios y máquinas | hecho; una máquina hasta ~4 000 M de documentos | `globaldedup` |
| Deduplicación contra un corpus ya construido (shards de texto de Auralis), que tiene prioridad y no se reescribe | hecho | `textsig`, `dedup --against` |

### Identificación de idioma

Sin modelos de terceros: Bayes ingenuo multinomial sobre n-gramas de
caracteres de 1 a 4, resumidos por hash en 2¹⁸ casillas (1 MB por lengua).
Se entrena con texto de Wikipedia, que `langid fetch-wiki` lee en streaming
del principio de los índices de CirrusSearch de Wikimedia
(`dumps.wikimedia.org/other/cirrus_search_index/FECHA/index_name=XXwiki_content/`,
`json.bz2`, texto plano en el campo `text`): no descarga el volcado entero,
solo los caracteres que pide.

```sh
# Las 6 lenguas de C2, 20 M de caracteres cada una, y 17 más con 5 M
auralis-crawl langid fetch-wiki --out wiki --langs es,en,pt,ca,gl,fr,it
auralis-crawl langid fetch-wiki --out wikix --train-chars 5000000 --test-chars 500000 \
    --langs gl,eu,de,nl,pl,ro,sv,da,fi,cs,tr,hu,ru,el,ar,zh,ja
auralis-crawl langid train --out idioma.alid es=wiki/es.txt ... ja=wikix/ja.txt
auralis-crawl langid eval idioma.alid es=wiki/es-doc.txt ...     # párrafos
auralis-crawl warc --langid idioma.alid --lang es,pt,ca,en,fr,it ...
```

`fetch-wiki` deja por lengua `XX.txt` (entrenar), `XX-doc.txt` (primeros 400
caracteres de los artículos siguientes, para probar) y `XX-short.txt` (una
frase de 40–150 caracteres de cada uno). Salta los artículos de menos de
1 000 caracteres (`--min-chars`): son esbozos creados por bots, casi todo
nombres propios o latín. Con ellos, el sueco (miles de esbozos de especies)
se quedaba con el latín taxonómico y los esbozos de escarabajos en portugués
salían como sueco.

Cada documento lleva la lengua elegida, su `lang_margin` (ventaja media por
n-grama, en nats, sobre la segunda) y su `lang_fit` (ver más abajo).

**Medida** (diciembre de 2026, volcado 20261220, modelo de 23 lenguas, 24 MB).
Unos 5 000 artículos de prueba por lengua de C2 y unos 1 270 por lengua
extra, que no se usaron para entrenar:

| Lengua | Frases de 40–150 caracteres | Párrafos de 400 caracteres |
|---|---|---|
| es | 97,2 % | 99,3 % |
| en | 98,1 % | 99,6 % |
| pt | 97,1 % | 99,5 % |
| ca | 98,3 % | 99,8 % |
| fr | 97,8 % | 99,8 % |
| it | 96,5 % | 99,6 % |
| gl | 93,7 % | 99,4 % |
| eu | 92,7 % | 99,5 % |
| Las 23 | 95,5 % | 99,6 % (52 059 de 52 278) |

En frases cortas los fallos son sobre todo nombres propios y títulos en otra
lengua (una frase con un título en inglés sale como inglés). El gallego se
confunde sobre todo con el portugués y el español, como cabe esperar. En
esa medida, el chino y el japonés salen al 50 % y al 78 % en frases cortas
por un fallo de la prueba, no del modelo: las frases se cortaban por el
punto latino y en esas Wikipedias eran trozos en inglés. Ya está corregido
(«。»). En párrafos dan 98,5 % y 99,8 %.

Antes de Wikipedia, con Europarl (5 lenguas, debates parlamentarios) y la
Declaración Universal para el catalán, el catalán no era fiable: «El
parlament de Catalunya ha aprovat la llei» salía como español. Con
Wikipedia sale como catalán con margen 0,51.

**Lenguas que el modelo no tiene.** El margen solo compara lenguas del
modelo. Por eso cada documento lleva también `lang_fit`: la log-verosimilitud
media por n-grama en la lengua elegida más la entropía de esa lengua, que se
calcula del propio modelo al cargarlo. Vale cerca de 0 para texto de esa
lengua y baja para otras. Con un modelo de solo las 6 lenguas de C2 no
basta: con `--min-lang-fit -1.25` pasaban el 87 % de los párrafos en alemán
y el 96 % de los neerlandeses. La defensa principal es que el modelo tenga
muchas lenguas: así el alemán sale como `de` y `--lang` lo quita.

Con el modelo de 23 lenguas y la Declaración Universal en 10 lenguas que no
tiene (estonio, letón, lituano, eslovaco, esloveno, croata, indonesio,
suajili, islandés, albanés), casi todo sale como la lengua más cercana que
sí tiene (eslovaco, esloveno y croata como checo; estonio y lituano como
finés; islandés como danés): solo 4 de 516 párrafos (0,8 %) pasarían como
lengua de C2 con `--lang es,pt,ca,en,fr,it`. Con `--min-lang-fit -1.25` se
aceptan del 99,5 % al 99,9 % de los párrafos de las lenguas de C2 y del
gallego. Para Auralis multilingüe, el siguiente paso es añadir más lenguas
al modelo: `fetch-wiki` sirve para cualquier Wikipedia.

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

Las regex usan límites de palabra ASCII (`(?-u:\b)`): con `\b` Unicode el
crate `regex` no puede usar su motor rápido en texto que no es ASCII, que es
casi todo el español. Además, un texto sin `@` ni al menos 7 cifras no pasa
por ninguna regex. Con las páginas de trafilatura el borrado es el mismo byte
a byte y el pipeline completo pasa de 2,15 s a 1,58 s.

### Shards

`--out-dir DIR --shards N` escribe `NNNN.txt` en el formato de
`scripts/fetch_c2_corpus.py` (un párrafo por línea, documentos separados por
una línea vacía) y `shards.tsv` con bytes, sha256 y documentos de cada uno. El
shard lo deciden los 4 primeros bytes del sha256 del texto, así que no
depende del orden de entrada. Probado con `auralis dataset build`.

### Contenido principal

`extract` divide la página en bloques (párrafos, elementos de lista,
celdas…) y anota en cada uno cuántos caracteres son de enlaces y si está
dentro de un accesorio: `nav`, `footer`, `aside`, `menu`, los `role` de
navegación, cabecera y pie, y clases o id como `site-footer`,
`cookie_banner` o `navbar`. Una clase solo cuenta si la palabra va al
principio o al final del nombre y no hay ninguna de contenido (`content`,
`post`, `article`, `entry`…): `content-sidebar-wrap` y `tab-menu--product`
no son accesorios. `html`, `body`, `main`, `article` y `form` nunca lo son
por su clase.

`content` clasifica los bloques como en jusText, simplificado: malo si es
accesorio o más de la mitad son enlaces; bueno si tiene 12 palabras o más,
termina como una frase y casi no tiene enlaces, o si tiene 40 o más; corto,
el resto. Los cortos se quedan si son un título antes de texto bueno o están
entre dos bloques buenos. Un bloque de 80 palabras o más, sin enlaces y que
termina en frase se queda aunque esté marcado como accesorio: con HTML mal
cerrado la marca se extiende de más.

`auralis-crawl html PÁGINA --all` muestra cada bloque y por qué se queda o
se descarta.

**Medida** con las 1 018 páginas de prueba de
[trafilatura](https://github.com/adbar/trafilatura) (`tests/evaldata.json`:
noticias, blogs y tiendas; 689 en alemán, 170 en inglés, 48 en español), que
dan para cada página frases que deben salir y frases que no:

| | Frases que deben salir y salen | Frases que no deben salir y no salen | Páginas vacías |
|---|---|---|---|
| Todos los bloques | 94,6 % | 4,0 % | 3 |
| Contenido principal | 77,4 % | 89,0 % | 67 |
| Contenido principal, solo español | 83,9 % | 87,9 % | 3 |

Para un corpus importa más lo segundo (que no entre basura) que lo
primero. Probé a dejar entrar frases de 5 o más palabras pegadas a un bloque
bueno: sube la primera columna al 79,8 % pero la segunda baja al 86,5 % (al
79 % en español), así que no se usa. trafilatura llega más lejos en su
propio conjunto; esto es una primera versión sin listas por lengua.

La medida destapó dos fallos que ya estaban en `main`: el decodificador de
entidades entraba en pánico si había un carácter de varios bytes cerca de un
`&`, y `<form>` estaba entre los elementos que se ignoran, lo que dejaba sin
texto las páginas ASP.NET, que envuelven todo en un formulario. Sacando
todos los bloques, las páginas vacías bajaron de 132 a 3.

### Calidad

`quality` aplica, por este orden, las reglas de Gopher y C4 adaptadas: entre
50 y 100 000 palabras, longitud media de palabra de 3 a 10, como mucho 0,1
`#` o elipsis por palabra, como mucho un 90 % de líneas con viñeta y un 30 %
acabadas en elipsis, al menos un 80 % de palabras con alguna letra, al menos
2 palabras vacías distintas de la lengua, al menos un 60 % de letras y como
mucho un 30 % de líneas repetidas. Las palabras vacías son listas propias,
cortas, para es, en, pt, ca, fr e it; con lengua detectada se usa la suya y,
si no, la unión. El informe cuenta los descartes por regla.

**Relleno y avisos.** Antes de las reglas, `strip_notices` quita las
líneas cortas (menos de 40 palabras) que son avisos: «activa JavaScript»,
cookies y «todos los derechos reservados», en las seis lenguas de C2. Cada
trozo del patrón tiene que empezar una palabra, para que `activ` no encaje
en «interactivité». Después, la regla `placeholder` descarta la página si
contiene «lorem ipsum» (como C4) o tres palabras distintas del latín de
relleno (`consectetur`, `vivamus`, `pellentesque`…): así también caen las
plantillas que no empiezan por «Lorem».

Medido con los 16 116 documentos de los dos primeros WARC de CC-MAIN-2026-30
(`cargo run --release --example refilter -- *.jsonl`): 67 son relleno, y de
las 18 que no dicen «lorem ipsum» literalmente, las 18 eran relleno de
verdad, revisadas a mano. Entre ellas estaba una plantilla con
`lang="es"` que se había colado en el español. Se quitan 228 líneas de aviso
en 211 documentos. En una muestra de 25 hubo un falso positivo
(«interactivité»), que se corrigió con la regla de principio de palabra.

Lo siguiente es un clasificador pequeño, entrenado por nosotros, que
distinga páginas parecidas a Wikipedia o a los libros de C1 de páginas web
al azar.

### A escala: `batch` y `dedup`

Un volcado de Common Crawl son unos 90 000 WARC. El flujo para la red de
máquinas de confianza ([ADR 0003](https://github.com/AuriaLABS/Auralis/blob/main/docs/adr/0003-trusted-network.md)):

```sh
# La lista de un volcado (unos 90 000 WARC):
#   https://data.commoncrawl.org/crawl-data/CC-MAIN-AAAA-SS/warc.paths.gz
# En cada máquina k de N, con la misma lista:
auralis-crawl batch --list warc.paths.gz --base-url https://data.commoncrawl.org/ \
    --worker k/N --jobs 8 --langid c2.alid --lang es,pt,ca,en,fr,it --work-dir trabajo-k

# Después, en una máquina con los directorios de todas:
auralis-crawl dedup --out-dir c2 --shards 64 trabajo-0 trabajo-1 ...
```

**`batch`** deja por cada WARC un `.jsonl` con los documentos, un `.sig` con
sus 16 claves de banda MinHash, ordenadas por banda, y un `.done` con el
informe del fichero. Se escriben como `.tmp` y se renombran al terminar, con
el `.done` el último: al relanzar se saltan los terminados y un corte no deja
nada a medias. La salida de un WARC solo depende de él, así que es la misma
byte a byte con 1 hilo o con muchos, y en una máquina o repartida.
`--worker k/N` toma los WARC `k`, `k+N`, `k+2N`… de la lista: cada máquina
sabe qué le toca sin coordinarse.

**`dedup`** numera todos los documentos en un orden fijo (directorios en el
orden dado y, dentro, ficheros por nombre), lee las claves banda a banda y
une con union-find los que comparten alguna. De cada grupo se queda el
primero, así que el orden de los directorios es la prioridad: si se pasa
primero el de Wikipedia y después el de la web, entre dos copias se queda la
de Wikipedia. En memoria solo hay la tabla de una banda: unos 30 bytes por
documento, así que 16 GB dan para unos 400 M de documentos. Como en FineWeb,
compartir una banda basta para contar como duplicado, sin comparar las firmas
completas.

**Medida** con las 1 018 páginas de trafilatura repartidas en 8 WARC (150 MB
sin comprimir) y 100 de ellas copiadas con otra URL en otro fichero:

| | Resultado |
|---|---|
| 1 hilo / 2 hilos | 2,0 s / 1,0 s, salida idéntica byte a byte |
| Relanzar | los 8 WARC se saltan |
| Cortado con `kill -9` y relanzado | mismos ficheros que sin cortar |
| `--worker 0/2` y `1/2` en dos directorios | 8 WARC en total, mismos textos tras `dedup` |
| `dedup` | 945 documentos, se quedan 869: los mismos que con la deduplicación en memoria de `warc` |

Unos 75 MB por segundo y por núcleo sin modelo de idioma. Un WARC de Common
Crawl (≈ 1 GB comprimido, ≈ 4–5 GB de registros) tardaría así alrededor de
un minuto por núcleo: unas 1 500 horas de núcleo por volcado.

### Lectura remota

Las entradas de `batch` pueden ser URL. `remote::ResumableReader` las lee en
streaming, así que el WARC no se guarda en disco: solo quedan el `.jsonl`,
el `.sig` y el `.done`. Si la conexión se corta o el servidor responde 429 o
5xx, espera (1 s, 2 s, 4 s… hasta 60 s, o lo que diga `Retry-After`) y vuelve
a pedir desde el byte en que iba con `Range`. La reanudación es en bytes
comprimidos, por debajo del descompresor gzip, que no nota el corte. Si el
servidor ignora `Range`, descarta los bytes ya leídos. 404, 403 y demás 4xx
son definitivos. El contador de intentos vuelve a cero tras cada MB leído sin
error, así que una descarga larga aguanta muchos cortes separados. Si un WARC
falla del todo, queda sin `.done` y se reintenta al relanzar.

Se identifica como `AuralisCrawl/<versión> (+https://github.com/AuriaLABS/Auralis-Crawl)`.
Common Crawl pide no abrir demasiadas conexiones a la vez: cada hilo de
`batch` es una descarga, así que con `--jobs` se controlan las dos cosas.
Con más núcleos que ancho de banda, mejor pocos hilos por máquina y más
máquinas.

Probado con un servidor local que responde 503, corta la conexión al 40 % e
ignora `Range`: los bytes leídos son idénticos al fichero y `batch` da los
mismos documentos y firmas que con el fichero local. Con `python -m
http.server` y una `warc.paths.gz` de rutas relativas, los 8 WARC de prueba dan
las mismas firmas que en local. No se ha probado contra
data.commoncrawl.org: este entorno no llega a ese servidor.

**Contra un corpus ya construido.** Para añadir una fuente a un corpus de
Auralis sin tocarlo (por ejemplo el rastreo propio a `c2-multi`),
`textsig` calcula las firmas de sus shards de texto (un `.sig` y un `.done`
por shard, sin `.jsonl`) y `dedup --against DIR` las pone delante de todo:
sus documentos tienen prioridad, no se escriben, y los de los directorios de
batch que se les parezcan se quitan. La tokenización de MinHash (palabras en
minúsculas sin puntuación) no depende de los saltos de línea ni del
extractor, así que una misma página extraída por FineWeb y por Auralis-Crawl
sale como duplicada si comparte la mayor parte del texto. En el PC de
desarrollo, unos 3,4 s por shard de 60 MB con un hilo.

Para pasar de unos 400 M de documentos hay que repartir también `dedup`:
cada máquina se queda con las claves cuyo hash le toca y después se unen los
grupos. Es el siguiente paso cuando haga falta.

## Pieza 2: rastreador (`crawl`)

Empieza por una lista de sitios con un motivo por sitio. La de C2 va dentro
del programa (`sitios/c2.toml`, unos 60 sitios de las siete lenguas (con gallego):
bibliotecas digitales, universidades, revistas en acceso abierto, prensa con
licencia libre, organismos públicos); `--sites` usa otra. Desde lo que guarda
va **descubriendo** sitios nuevos (`--explore N`, por defecto 2000): un host
entra si las páginas guardadas de un sitio lo enlazan 2 veces o más, como
mucho 3 hosts por dominio y 300 páginas por sitio descubierto, los más
enlazados primero. Con `--langid` y `--lang`, una página en otra lengua ni se
guarda ni se siguen sus enlaces, así que la exploración se queda en las lenguas
de C2. Un sitio que no da ninguna página útil en sus 50 primeras peticiones se
deja.

Reglas, que el código hace cumplir y no se pueden desactivar por opción:

- **robots.txt (RFC 9309)** con el token `AuralisCrawl`; si no se puede leer
  por un error 5xx o de red, no se rastrea ese sitio. `Crawl-delay` se respeta.
- **Reservas TDM**: el fichero `/.well-known/tdmrep.json` (W3C TDMRep), que
  hace que lo reservado ni se pida; `tdm-reservation` y `X-Robots-Tag: noai`
  en cabecera, que hacen que no se guarde. Las de `<meta>` las quita el
  pipeline.
- **Sin saltarse medidas técnicas**: solo GET, sin cookies ni formularios; un
  401 o 403 se anota y se deja. No se rastrean redes sociales ni servicios con
  todo detrás de registro, buscadores, tiendas, acortadores, Wikimedia (se usan
  sus volcados), dominios reservados ni sitios de piratería (`crawl::DENY` y
  `crawl::PIRACY`).
- **Identificable**: `User-Agent: AuralisCrawl/<versión> (+https://github.com/AuriaLABS/Auralis-Crawl; contacto)`.
  El contacto por defecto son las incidencias del repositorio, donde se piden
  las exclusiones.
- **Educado**: una petición cada vez por sitio, como mínimo 1 s entre ellas
  (`--delay` no baja de 1) o el `Crawl-delay` si es mayor, y retroceso ante
  429 y 503. `--jobs` (16 por defecto) es cuántos sitios a la vez.
- **Procedencia**: cada respuesta HTML se guarda en WARC 1.1 propio
  (`HOST-NNNNN.warc.gz`, con `warcinfo`, fecha, URL, cabeceras y sha256 del
  cuerpo); `batch` y `dedup` lo procesan igual que Common Crawl.
- **PDF**: de un PDF (hasta 20 MB) no se guarda el fichero sino su texto
  limpio (`pdf.rs`: sin cabeceras ni pies repetidos ni números de página,
  palabras partidas unidas, ligaduras deshechas), en un registro WARC
  `conversion` con la URL y la longitud y el sha256 del original. `batch` lo
  trata como cualquier documento (lengua, calidad, datos personales,
  duplicados). Un PDF escaneado no tiene texto y no se guarda. Los sitios de
  la lista que terminaron antes de esto se reanudan para pedir sus PDF.
- **Compacto**: antes de guardar se quitan del HTML `script`, `style`, `svg`
  y demás elementos sin texto, comentarios, atributos de presentación o de
  JavaScript y espacios repetidos (`compact.rs`). Con 1895 páginas reales el
  WARC pasa de 22,4 KB a 9,7 KB por página (un 57 % menos) y lo extraído
  (texto, título, lengua, metas robots y TDM, contenido principal) es igual en
  todas (`examples/compactcheck.rs`). El registro lo marca con
  `WARC-Auralis-Compacted: html` y guarda la longitud y el sha256 del
  original. `dedup --out X.jsonl.gz` escribe la procedencia comprimida.
- **Estado a la vista**: `estado.txt`, reescrito cada minuto, resume páginas,
  tamaño, sitios, ritmo de la tanda, lenguas y por qué hay sitios sin páginas
  (`auralis-crawl estado DIR` imprime lo mismo).
- **Reanudable**: `sitios.tsv` (sitios conocidos), `HOST.visited`,
  `HOST.queue` y `HOST.fin` por sitio; al relanzar sigue donde lo dejó. Cada
  sitio terminado deja una línea en `informe.jsonl` con sus cifras.

Estas reglas siguen las del Código de Buenas Prácticas del AI Act para
modelos de propósito general (respetar robots.txt y las reservas legibles por
máquina, no eludir medidas técnicas, excluir dominios piratas). Antes de
publicar un modelo entrenado con datos rastreados hay que revisarlas con
quien se ocupe de los aspectos legales.

## Pares imagen-texto (`pairs`), para C4

Primer paso de los datos multimodales: de las páginas HTML de los WARC (de
Common Crawl o del rastreo propio), cada imagen con el texto que la describe,
su `alt` o el `<figcaption>` de su `<figure>` (el pie manda si es bueno). No se
descargan imágenes: queda la URL, el texto, la página, la licencia que declara
la página (`rel="license"`), la lengua, el tamaño y la fecha, en JSONL.

- Se respetan `noai`, `noimageai`, `notrain` y `noml` (cabecera o `<meta>`) y
  las reservas TDM: la página entera queda fuera.
- Fuera `data:`, SVG, GIF, iconos (menos de 128 px, o logo, icon, avatar…
  en el nombre) y textos que no describen: menos de 4 palabras o más de 80,
  nombres de fichero, «foto», «logo», listas de etiquetas, «pulse para…».
- Lengua del texto con el modelo de 23 lenguas; por debajo de 8 palabras
  manda el `<html lang>` de la página. Datos personales borrados. Sin
  repetidos (misma imagen o mismo texto).

Con las 1895 páginas de la primera prueba del rastreo: 20 913 imágenes y 1172
pares (es 1048, ca 93, en 16, pt 11), un 9 % de páginas con `noai` o reserva
TDM. Solo 8 pares vienen de páginas que declaran licencia: la licencia de cada
imagen hay que comprobarla al descargarla, que es el paso siguiente (con las
mismas reglas que el rastreo: robots.txt del host de la imagen, ritmo y TDM).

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
