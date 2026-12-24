// Eight tasks search for primes and send each one through a channel.
use std::sync::mpsc::channel;
use std::thread::spawn;

fn is_prime(n: i64) -> bool {
    let mut divisor = 3;
    while divisor * divisor <= n {
        if n % divisor == 0 {
            return false;
        }
        divisor += 2;
    }
    true
}

fn main() {
    let (sender, primes) = channel();
    for first in 0..8 {
        let sender = sender.clone();
        spawn(move || {
            let mut n = 3 + 2 * first;
            while n < 4_000_000 {
                if is_prime(n) {
                    sender.send(n).unwrap();
                }
                n += 16;
            }
        });
    }
    drop(sender);
    let mut count = 0;
    let mut sum = 0;
    for prime in primes {
        count += 1;
        sum += prime;
    }
    println!("{count} {sum}");
}
