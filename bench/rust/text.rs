// Writes lines with fields, reads them again and changes them.
use std::fmt::Write;

fn main() {
    let mut text = String::new();
    for n in 0..500_000 {
        writeln!(text, "{n},item {},{},open", n % 977, n * 7 % 1000).unwrap();
    }
    let mut total = 0;
    let mut kept = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(',').collect();
        let amount: i64 = fields[2].parse().unwrap_or(0);
        total += amount;
        if fields[1].ends_with('7') {
            kept.push(format!("{}={amount}", fields[1].to_uppercase()));
        }
    }
    let joined = kept.join(";").replace("ITEM ", "i");
    println!("{} {total} {} {}", text.len(), kept.len(), joined.len());
}
