//! Distribución de `lang_fit` y de la lengua elegida en ficheros de párrafos
//! (separados por línea vacía). Uso: fitcheck MODELO etiqueta=FICHERO...
use auralis_crawl::langid::Model;

fn main() {
    let mut args = std::env::args().skip(1);
    let m = Model::load(&mut std::io::BufReader::new(
        std::fs::File::open(args.next().unwrap()).unwrap(),
    ))
    .unwrap();
    for spec in args {
        let (label, path) = spec.split_once('=').unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        let mut fits: Vec<f64> = text
            .split("\n\n")
            .filter(|p| p.trim().len() > 40)
            .filter_map(|p| m.guess(p).map(|g| g.fit))
            .collect();
        fits.sort_by(f64::total_cmp);
        let q = |f: f64| fits[((fits.len() - 1) as f64 * f) as usize];
        let acc =
            |t: f64| fits.iter().filter(|&&x| x >= t).count() as f64 / fits.len() as f64 * 100.0;
        println!(
            "{label:10} n={:5} p1 {:.2} p10 {:.2} mediana {:.2} p90 {:.2} | aceptados con -1.25: {:5.1} %  -1.0: {:5.1} %  -0.75: {:5.1} %",
            fits.len(), q(0.01), q(0.1), q(0.5), q(0.9), acc(-1.25), acc(-1.0), acc(-0.75)
        );
    }
}
