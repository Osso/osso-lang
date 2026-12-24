// Primes with a sieve, then the edit distance of two lists.
fn sieve(limit: usize) -> Vec<i64> {
    let mut is_prime = vec![true; limit];
    let mut primes = Vec::new();
    for n in 2..limit {
        if is_prime[n] {
            primes.push(n as i64);
            let mut multiple = n * n;
            while multiple < limit {
                is_prime[multiple] = false;
                multiple += n;
            }
        }
    }
    primes
}

fn distance(a: &[i64], b: &[i64]) -> i64 {
    let mut row: Vec<i64> = (0..=b.len() as i64).collect();
    for i in 0..a.len() {
        let mut corner = row[0];
        row[0] = i as i64 + 1;
        for j in 0..b.len() {
            let change = if a[i] == b[j] { corner } else { corner + 1 };
            corner = row[j + 1];
            row[j + 1] = change.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

fn main() {
    let primes = sieve(10_000_000);
    println!("{}", primes.len());
    let a: Vec<i64> = primes.iter().take(6000).map(|p| p % 10).collect();
    let b: Vec<i64> = primes.iter().skip(6000).take(6000).map(|p| p % 10).collect();
    println!("{}", distance(&a, &b));
}
