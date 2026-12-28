//! Auralis-Crawl: herramientas para construir los corpus de Auralis.
//!
//! - [`warc`]: lectura en streaming de WARC (Common Crawl, Internet Archive).
//! - [`http`]: respuestas HTTP guardadas en los registros `response`.
//! - [`extract`]: texto y señales de derechos de una página HTML.
//! - [`robots`]: robots.txt (RFC 9309) y exclusiones de IA.
//! - [`dedup`]: deduplicación aproximada con MinHash y LSH.
//! - [`pipeline`]: de un registro WARC a un documento con procedencia.
//!
//! Diseño y reglas de uso: `docs/DESIGN.md`.

pub mod dedup;
pub mod extract;
pub mod http;
pub mod pipeline;
pub mod robots;
pub mod warc;

/// Token de producto con el que se identifica el rastreador en robots.txt.
pub const USER_AGENT_PRODUCT: &str = "AuralisCrawl";
