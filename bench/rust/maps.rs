// Counts numbers and words.
use std::cmp::Reverse;
use std::collections::HashMap;

fn next(seed: i64) -> i64 {
    (seed * 1103515245 + 12345) % 2147483648
}

fn main() {
    let mut seed = 42;
    let mut numbers: HashMap<i64, i64> = HashMap::new();
    for _ in 0..2_000_000 {
        seed = next(seed);
        *numbers.entry(seed / 16 % 100_000).or_default() += 1;
    }
    let mut words: HashMap<String, i64> = HashMap::new();
    for _ in 0..1_000_000 {
        seed = next(seed);
        *words.entry(format!("word{}", seed / 16 % 50_000)).or_default() += 1;
    }
    println!("{} {}", numbers.len(), words.len());
    let mut top: Vec<(String, i64)> = words.into_iter().collect();
    top.sort_by(|a, b| (Reverse(a.1), &a.0).cmp(&(Reverse(b.1), &b.0)));
    for (word, count) in top.iter().take(5) {
        println!("{word} {count}");
    }
}
