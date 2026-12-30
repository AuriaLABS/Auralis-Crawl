//! Candidatos a sitios nuevos de los enlaces de un directorio de rastreo.
fn main() {
    let d = std::env::args().nth(1).unwrap();
    let v = auralis_crawl::crawl::harvest_candidates(std::path::Path::new(&d), 2).unwrap();
    for (h, s, n) in v
        .iter()
        .filter(|x| !auralis_crawl::crawl::denied(&x.0))
        .take(25)
    {
        println!("{s}\t{n}\t{h}");
    }
    println!("{} hosts", v.len());
}
