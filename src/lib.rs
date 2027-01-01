//! Auralis-Crawl: herramientas para construir los corpus de Auralis.
//!
//! - [`warc`]: lectura en streaming de WARC (Common Crawl, Internet Archive).
//! - [`http`]: respuestas HTTP guardadas en los registros `response`.
//! - [`extract`]: bloques de texto y señales de derechos de una página HTML.
//! - [`content`]: contenido principal (sin menús, pies, listas de enlaces).
//! - [`quality`]: reglas de calidad tipo Gopher, con palabras vacías por lengua.
//! - [`robots`]: robots.txt (RFC 9309) y exclusiones de IA.
//! - [`dedup`]: deduplicación aproximada con MinHash y LSH.
//! - [`langid`]: identificación de idioma propia (n-gramas de caracteres).
//! - [`pii`]: borrado de correos, teléfonos, DNI/NIE e IBAN.
//! - [`shards`]: salida en el formato de los corpus de Auralis.
//! - [`pipeline`]: de un registro WARC a un documento con procedencia.
//! - [`batch`]: muchos WARC en paralelo, reanudable y repartible entre máquinas.
//! - [`remote`]: WARC por HTTP, en streaming y reanudable.
//! - [`wiki`]: texto de Wikipedia (CirrusSearch) para entrenar el detector.
//! - [`crawl`]: rastreador dirigido (lista de sitios, robots.txt, TDMRep).
//! - [`warcwriter`]: escritura de WARC propios.
//! - [`globaldedup`]: deduplicación global por bandas de lo que deja `batch`.
//!
//! Diseño y reglas de uso: `docs/DESIGN.md`.

pub mod batch;
pub mod commons;
pub mod compact;
pub mod content;
pub mod crawl;
pub mod dedup;
pub mod extract;
pub mod globaldedup;
pub mod http;
pub mod images;
pub mod langid;
pub mod pairs;
pub mod pdf;
pub mod pii;
pub mod pipeline;
pub mod quality;
pub mod remote;
pub mod robots;
pub mod shards;
pub mod status;
pub mod tdmtext;
pub mod textsig;
pub mod warc;
pub mod warcwriter;
pub mod wiki;

/// Token de producto con el que se identifica el rastreador en robots.txt.
pub const USER_AGENT_PRODUCT: &str = "AuralisCrawl";
