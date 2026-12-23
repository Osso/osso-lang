//! Parse speed on the example programs, repeated to about 50,000 lines.

use std::time::Instant;

fn main() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
    let sources: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "osl"))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    let lines_per_round: usize = sources.iter().map(|source| source.lines().count()).sum();
    let rounds = 50_000 / lines_per_round + 1;
    let start = Instant::now();
    for _ in 0..rounds {
        for source in &sources {
            assert!(std::hint::black_box(osso::parser::parse(source)).errors.is_empty());
        }
    }
    let elapsed = start.elapsed();
    let lines = rounds * lines_per_round;
    println!("{lines} lines in {elapsed:?}, one thread");
}
