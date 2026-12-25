//! The greatest common divisor. Big numbers use Lehmer's method: the first bits of both numbers give many steps of Euclid's method at once. (Knuth, The Art of Computer Programming, 4.5.2 L)

use num_bigint::{BigInt, BigUint};

/// Bits of a number that give the steps. The factors of the steps then fit in an `i64`.
const HEAD_BITS: u32 = 62;

/// The binary method. The right number is not zero.
pub fn common_divisor(left: u64, right: u64) -> u64 {
    // The left number is often much larger, and one division is cheaper than a step for each bit.
    let (mut a, mut b) = (right, left % right);
    if b == 0 {
        return a;
    }
    let shift = (a | b).trailing_zeros();
    a >>= a.trailing_zeros();
    while b != 0 {
        b >>= b.trailing_zeros();
        // Without a branch: the processor cannot predict which one is smaller.
        (a, b) = (a.min(b), a.abs_diff(b));
    }
    a << shift
}

/// The right number is not zero.
pub fn wide_common_divisor(left: u128, right: u128) -> u128 {
    let (mut a, mut b) = (left, right);
    while b != 0 {
        if let (Ok(a), Ok(b)) = (u64::try_from(a), u64::try_from(b)) {
            return common_divisor(a, b).into();
        }
        (a, b) = (b, a % b);
    }
    a
}

pub fn greatest_common_divisor(left: &BigInt, right: &BigInt) -> BigInt {
    let mut large = left.magnitude().to_u64_digits();
    let mut small = right.magnitude().to_u64_digits();
    if is_less(&large, &small) {
        std::mem::swap(&mut large, &mut small);
    }
    while large.len() > 2 && !small.is_empty() {
        match steps(&large, &small) {
            Some(steps) => apply(steps, &mut large, &mut small),
            None => {
                let rest = to_number(&large) % to_number(&small);
                large = std::mem::replace(&mut small, rest.to_u64_digits());
            }
        }
    }
    if small.is_empty() {
        return to_number(&large).into();
    }
    wide_common_divisor(to_wide(&large), to_wide(&small)).into()
}

fn is_less(left: &[u64], right: &[u64]) -> bool {
    left.len().cmp(&right.len()).then_with(|| left.iter().rev().cmp(right.iter().rev())).is_lt()
}

fn to_number(digits: &[u64]) -> BigUint {
    BigUint::new(digits.iter().flat_map(|digit| [*digit as u32, (digit >> 32) as u32]).collect())
}

fn to_wide(digits: &[u64]) -> u128 {
    digits.iter().rev().fold(0, |wide, digit| wide << 64 | u128::from(*digit))
}

/// `[a, b, c, d]`: the next numbers are `a * large + b * small` and `c * large + d * small`.
type Steps = [i64; 4];

/// The steps that are sure from the first bits, or `None` when not one is.
fn steps(large: &[u64], small: &[u64]) -> Option<Steps> {
    let top = large.len() - 1;
    let shift = 128 - HEAD_BITS - large[top].leading_zeros();
    let head = |digits: &[u64]| {
        let digit = |at: usize| u128::from(digits.get(at).copied().unwrap_or(0));
        ((digit(top) << 64 | digit(top - 1)) >> shift) as i64
    };
    let (mut x, mut y) = (head(large), head(small));
    let [mut a, mut b, mut c, mut d] = [1, 0, 0, 1];
    while y + c != 0 && y + d != 0 {
        let quotient = (x + a) / (y + c);
        if quotient != (x + b) / (y + d) {
            break;
        }
        (a, c) = (c, a - quotient * c);
        (b, d) = (d, b - quotient * d);
        (x, y) = (y, x - quotient * y);
    }
    (b != 0).then_some([a, b, c, d])
}

fn apply([a, b, c, d]: Steps, large: &mut Vec<u64>, small: &mut Vec<u64>) {
    small.resize(large.len(), 0);
    let (mut first, mut second) = (0i128, 0i128);
    for (x, y) in large.iter_mut().zip(small.iter_mut()) {
        let (left, right) = (i128::from(*x), i128::from(*y));
        first += i128::from(a) * left + i128::from(b) * right;
        second += i128::from(c) * left + i128::from(d) * right;
        (*x, *y) = (first as u64, second as u64);
        first >>= 64;
        second >>= 64;
    }
    for digits in [large, small] {
        let used = digits.iter().rposition(|digit| *digit != 0).map_or(0, |last| last + 1);
        digits.truncate(used);
    }
}

#[cfg(test)]
mod tests {
    use num_integer::Integer;

    use super::*;

    /// Numbers of up to 700 bits, some with runs of zeros and ones.
    fn number(state: &mut u64) -> BigInt {
        let mut next = || {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            *state
        };
        let digits = (0..next() % 12).map(|_| match next() % 4 {
            0 => 0,
            1 => u64::MAX,
            _ => next(),
        });
        let digits: Vec<u64> = digits.collect();
        BigInt::from(to_number(&digits) >> (next() % 64))
    }

    #[test]
    fn small_numbers_agree_with_the_library() {
        let mut state = 1;
        let mut next = |bits: u32| {
            state = u128::wrapping_mul(state, 0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645) + 1;
            state >> (128 - bits)
        };
        for round in 0..200_000 {
            let (common, a, b) = (next(1 + round % 60), next(1 + round % 67), next(1 + round % 65));
            let (left, right) = (common * a, common * b + 1 - round as u128 % 2);
            if right != 0 {
                assert_eq!(wide_common_divisor(left, right), left.gcd(&right), "{left} {right}");
            }
        }
    }

    #[test]
    fn it_agrees_with_the_binary_method() {
        let mut state = 88_172_645_463_325_252;
        for _ in 0..20_000 {
            let [a, b, common] = [(); 3].map(|()| number(&mut state));
            for (left, right) in [(&a * &common, -&b * &common), (a.clone(), &a + 1), (b, common)] {
                let found = greatest_common_divisor(&left, &right);
                assert_eq!(found, left.gcd(&right), "{left} {right}");
            }
        }
    }
}
